#![allow(unsafe_op_in_unsafe_fn)]
//! Live GLIDE floating liquid-glass UI integrated with the native Rust engine.
//! Visual design ported directly from the standalone two-view preview (Compact ↔ Detail):
//! - True optical background refraction (19-tap Gaussian blur, chromatic dispersion, 165% saturation)
//! - Cute manta glider emblem with expressive blinking eyes
//! - Smooth animated drawer expansion & adaptive frosted tint
//! - Live wiring to AgentHarness, VoiceEngine, SteeringHub, Free Mouse config & Alt+Shift+Space hold-to-talk

use anyhow::Result;
use glide_agent::harness::Activity;
use glide_agent::AgentHarness;
use glide_core::{AppConfig, SteeringHub};
use glide_voice::VoiceEngine;
use fontdue::{Font, FontSettings};
use parking_lot::RwLock;
use std::f32::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;
use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PremultipliedColorU8, Stroke,
    Transform,
};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForSystem, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_NOREPEAT, MOD_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
    GetSystemMetrics, GetWindowDisplayAffinity, KillTimer, LoadCursorW, PostMessageW,
    PostQuitMessage, RegisterClassW, SetTimer, SetWindowDisplayAffinity, SetWindowPos, ShowWindow,
    SystemParametersInfoW, TranslateMessage, UpdateLayeredWindow, CS_HREDRAW, CS_VREDRAW,
    HWND_TOPMOST, IDC_ARROW, MSG, SM_CXSCREEN, SM_CYSCREEN, SPI_GETWORKAREA, SWP_NOACTIVATE,
    SW_HIDE, SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE,
    WDA_NONE, WM_APP, WM_DESTROY, WM_HOTKEY, WM_KEYDOWN, WM_LBUTTONDOWN, WM_TIMER, WNDCLASSW,
    WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

// --- GLIDE monochrome liquid-glass palette ---
const INK: (u8, u8, u8) = (0xFA, 0xFA, 0xF7);
const MUTED: (u8, u8, u8) = (0xED, 0xF3, 0xF4);
const LIVE: (u8, u8, u8) = (0xA4, 0xE5, 0xBF);
const UNDERSIDE: (u8, u8, u8) = (0xA3, 0xA7, 0xA6);
const FOLD: (u8, u8, u8) = (0x70, 0x75, 0x76);
const EYE_DARK: (u8, u8, u8) = (0x12, 0x14, 0x16);
const EYE_OK: (u8, u8, u8) = (0x00, 0x89, 0x6D);
const EYE_ERR: (u8, u8, u8) = (0xAC, 0x39, 0x32);
const SHADOW_INK: (u8, u8, u8) = (0x10, 0x16, 0x1B);
const GLASS_TINT: (u8, u8, u8) = (9, 20, 29);

type Rgba = (u8, u8, u8, u8);
const WHITE: Rgba = (INK.0, INK.1, INK.2, 255);
const MIST: Rgba = (MUTED.0, MUTED.1, MUTED.2, 206);
const MINT: Rgba = (LIVE.0, LIVE.1, LIVE.2, 255);
const DARK: Rgba = (9, 28, 29, 255);

const PAD_X: f32 = 18.0;
const PAD_TOP: f32 = 12.0;
const PAD_BOT: f32 = 22.0;
const WIDTH: f32 = 428.0;
const HEADER: f32 = 68.0;
const FULL: f32 = 284.0;

const TIMER_ANIM_ID: usize = 1;
const TIMER_HOLD_ID: usize = 2;
const HOTKEY_TALK_ID: i32 = 0xBD11;
const MSG_CLOSE_UI: u32 = WM_APP + 42;

static FONT_REG: OnceLock<Font> = OnceLock::new();
static FONT_BOLD: OnceLock<Font> = OnceLock::new();
static UI_HWND: AtomicIsize = AtomicIsize::new(0);
static HELD_CHORD: AtomicU32 = AtomicU32::new(0);
static UI_STATE: OnceLock<Mutex<UiState>> = OnceLock::new();

pub struct GlideUiShared {
    pub harness: AgentHarness,
    pub voice: VoiceEngine,
    pub hub: SteeringHub,
    pub config: Arc<RwLock<AppConfig>>,
    pub quit: Arc<AtomicBool>,
}

fn font_reg() -> &'static Font {
    FONT_REG.get_or_init(|| {
        let bytes = include_bytes!("../../../assets/fonts/Inter-Regular.ttf");
        Font::from_bytes(bytes.as_slice(), FontSettings::default()).expect("Inter-Regular.ttf")
    })
}

fn font_bold() -> &'static Font {
    FONT_BOLD.get_or_init(|| {
        let bytes = include_bytes!("../../../assets/fonts/Inter-SemiBold.ttf");
        Font::from_bytes(bytes.as_slice(), FontSettings::default()).expect("Inter-SemiBold.ttf")
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Compact,
    Detail,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Idle,
    Listening,
    Thinking,
    Acting,
    Speaking,
    Confirm,
    Error,
}

impl Phase {
    fn label(self) -> &'static str {
        match self {
            Phase::Idle => "Ready",
            Phase::Listening => "Listening",
            Phase::Thinking => "Thinking",
            Phase::Acting => "Acting",
            Phase::Speaking => "Speaking",
            Phase::Confirm => "Confirm",
            Phase::Error => "Error",
        }
    }

    fn art_phase(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Listening => "listening",
            Phase::Thinking | Phase::Acting => "thinking",
            Phase::Speaking => "speaking",
            Phase::Confirm => "proposal",
            Phase::Error => "error",
        }
    }
}

#[derive(Clone, Copy)]
struct RectF {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl RectF {
    fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

#[derive(Default)]
struct HitAreas {
    cycle_mode: Option<RectF>,
    edge_btn: Option<RectF>,
    shot_btn: Option<RectF>,
    stop_btn: Option<RectF>,
    head_chip: Option<RectF>,
    finger_chip: Option<RectF>,
    mouse_chip: Option<RectF>,
    mic_chip: Option<RectF>,
    approve_btn: Option<RectF>,
    deny_btn: Option<RectF>,
}

struct PendingConfirm {
    action: String,
    target: String,
    detail: String,
    reply: std::sync::mpsc::Sender<bool>,
}

struct LensCache {
    w: usize,
    h: usize,
    r_key: i32,
    field: Vec<(f32, f32)>,
    last_frame: Vec<u8>,
    target: Vec<u8>,
    previous: Vec<u8>,
    last_sample: Option<Instant>,
}

impl LensCache {
    fn new() -> Self {
        Self {
            w: 0,
            h: 0,
            r_key: 0,
            field: Vec::new(),
            last_frame: Vec::new(),
            target: Vec::new(),
            previous: Vec::new(),
            last_sample: None,
        }
    }

    fn ensure_field(&mut self, w: usize, h: usize, radius: f32) {
        let rk = (radius * 2.0).round() as i32;
        if self.w == w && self.h == h && self.r_key == rk {
            return;
        }
        self.w = w;
        self.h = h;
        self.r_key = rk;
        let r = radius.min(w as f32 * 0.5).min(h as f32 * 0.5);
        let hw = w as f32 * 0.5;
        let hh = h as f32 * 0.5;

        let mut dist = vec![0.0f32; w * h];
        for y in 0..h {
            let dy = (y as f32 + 0.5 - hh).abs() - (hh - r);
            for x in 0..w {
                let dx = (x as f32 + 0.5 - hw).abs() - (hw - r);
                dist[y * w + x] = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - r;
            }
        }

        let mut raw = vec![(0.0f32, 0.0f32); w * h];
        for y in 0..h {
            let y0 = y.saturating_sub(1);
            let y1 = (y + 1).min(h - 1);
            for x in 0..w {
                let d = dist[y * w + x];
                if d >= 0.0 {
                    continue;
                }
                let x0 = x.saturating_sub(1);
                let x1 = (x + 1).min(w - 1);
                let gx = (dist[y * w + x1] - dist[y * w + x0]) * 0.5;
                let gy = (dist[y1 * w + x] - dist[y0 * w + x]) * 0.5;
                let norm = gx.hypot(gy).max(1e-6);
                let t = (1.0 + d / 25.0).clamp(0.0, 1.0);
                let bend = -45.0 * (1.0 - (1.0 - t * t).max(0.0).sqrt()) / norm;
                raw[y * w + x] = (gx * bend, gy * bend);
            }
        }

        let mut smooth = vec![(0.0f32, 0.0f32); w * h];
        for y in 0..h {
            for x in 0..w {
                let (mut sx, mut sy, mut cnt) = (0.0f32, 0.0f32, 0.0f32);
                for dy in -1i32..=1 {
                    let ny = (y as i32 + dy).clamp(0, h as i32 - 1) as usize;
                    for dx in -1i32..=1 {
                        let nx = (x as i32 + dx).clamp(0, w as i32 - 1) as usize;
                        let p = raw[ny * w + nx];
                        sx += p.0;
                        sy += p.1;
                        cnt += 1.0;
                    }
                }
                smooth[y * w + x] = (sx / cnt, sy / cnt);
            }
        }
        self.field = smooth;
    }
}

fn render_liquid_glass(src_bgra: &[u8], w: usize, h: usize, radius: f32, cache: &mut LensCache) -> Vec<u8> {
    cache.ensure_field(w, h, radius);
    let mut refracted = vec![0.0f32; w * h * 3];

    let sample_ch = |x: f32, y: f32, ch: usize| -> f32 {
        let cx = x.clamp(0.0, (w - 1) as f32);
        let cy = y.clamp(0.0, (h - 1) as f32);
        let x0 = cx.floor() as usize;
        let y0 = cy.floor() as usize;
        let x1 = (x0 + 1).min(w - 1);
        let y1 = (y0 + 1).min(h - 1);
        let fx = cx - x0 as f32;
        let fy = cy - y0 as f32;
        let bi = 2 - ch;
        let p00 = src_bgra[(y0 * w + x0) * 4 + bi] as f32;
        let p10 = src_bgra[(y0 * w + x1) * 4 + bi] as f32;
        let p01 = src_bgra[(y1 * w + x0) * 4 + bi] as f32;
        let p11 = src_bgra[(y1 * w + x1) * 4 + bi] as f32;
        let top = p00 + (p10 - p00) * fx;
        let bot = p01 + (p11 - p01) * fx;
        top + (bot - top) * fy
    };

    let factors = [1.0f32, 1.12, 1.24];
    for y in 0..h {
        for x in 0..w {
            let (fx, fy) = cache.field[y * w + x];
            let base = (y * w + x) * 3;
            for ch in 0..3 {
                refracted[base + ch] = sample_ch(x as f32 + fx * factors[ch], y as f32 + fy * factors[ch], ch);
            }
        }
    }

    const K: [f32; 19] = [
        0.00148, 0.00380, 0.00874, 0.01799, 0.03315, 0.05467, 0.08065, 0.10648, 0.12579, 0.13298,
        0.12579, 0.10648, 0.08065, 0.05467, 0.03315, 0.01799, 0.00874, 0.00380, 0.00148,
    ];
    let mut temp = vec![0.0f32; w * h * 3];
    for y in 0..h {
        for x in 0..w {
            let (mut r, mut g, mut b) = (0.0f32, 0.0f32, 0.0f32);
            for (ki, &kv) in K.iter().enumerate() {
                let nx = (x as i32 + ki as i32 - 9).clamp(0, w as i32 - 1) as usize;
                let idx = (y * w + nx) * 3;
                r += refracted[idx] * kv;
                g += refracted[idx + 1] * kv;
                b += refracted[idx + 2] * kv;
            }
            let out = (y * w + x) * 3;
            temp[out] = r;
            temp[out + 1] = g;
            temp[out + 2] = b;
        }
    }

    let mut out_rgb = vec![0u8; w * h * 3];
    for y in 0..h {
        for x in 0..w {
            let (mut r, mut g, mut b) = (0.0f32, 0.0f32, 0.0f32);
            for (ki, &kv) in K.iter().enumerate() {
                let ny = (y as i32 + ki as i32 - 9).clamp(0, h as i32 - 1) as usize;
                let idx = (ny * w + x) * 3;
                r += temp[idx] * kv;
                g += temp[idx + 1] * kv;
                b += temp[idx + 2] * kv;
            }
            let luma = 0.213 * r + 0.715 * g + 0.072 * b;
            let out = (y * w + x) * 3;
            out_rgb[out] = (1.65 * r - 0.65 * luma).clamp(0.0, 255.0) as u8;
            out_rgb[out + 1] = (1.65 * g - 0.65 * luma).clamp(0.0, 255.0) as u8;
            out_rgb[out + 2] = (1.65 * b - 0.65 * luma).clamp(0.0, 255.0) as u8;
        }
    }
    out_rgb
}

unsafe fn sample_desktop_bgra(hwnd: HWND, sx: i32, sy: i32, w: i32, h: i32) -> Option<Vec<u8>> {
    let mut affinity = 0u32;
    if GetWindowDisplayAffinity(hwnd, &mut affinity).is_err() || affinity != WDA_EXCLUDEFROMCAPTURE.0 {
        return None;
    }
    if w <= 2 || h <= 2 {
        return None;
    }
    let hdc_screen = GetDC(HWND::default());
    let hdc_mem = CreateCompatibleDC(hdc_screen);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let Ok(dib) = CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
        let _ = DeleteDC(hdc_mem);
        ReleaseDC(HWND::default(), hdc_screen);
        return None;
    };
    let old = SelectObject(hdc_mem, dib);
    let ok = BitBlt(hdc_mem, 0, 0, w, h, hdc_screen, sx, sy, SRCCOPY).is_ok();
    let data = if ok && !bits.is_null() {
        Some(std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize).to_vec())
    } else {
        None
    };
    SelectObject(hdc_mem, old);
    let _ = DeleteObject(dib);
    let _ = DeleteDC(hdc_mem);
    ReleaseDC(HWND::default(), hdc_screen);
    data
}

struct UiState {
    shared: Arc<GlideUiShared>,
    mode: ViewMode,
    head_on: bool,
    finger_on: bool,
    shot_mode: bool,
    bottom: bool,
    height: f32,
    tick: Instant,
    run_started: Option<Instant>,
    shot_started: Instant,
    notice: String,
    notice_until: Option<Instant>,
    animation: [f32; 4],
    start: Instant,
    scale: f32,
    hits: HitAreas,
    lens: LensCache,
    pending_confirm: Option<PendingConfirm>,
}

impl UiState {
    fn new(shared: Arc<GlideUiShared>, scale: f32) -> Self {
        let free = !shared.config.read().pointer_independent_mode;
        Self {
            shared,
            mode: ViewMode::Compact,
            head_on: false,
            finger_on: false,
            shot_mode: false,
            bottom: false,
            height: HEADER,
            tick: Instant::now(),
            run_started: None,
            shot_started: Instant::now(),
            notice: String::new(),
            notice_until: None,
            animation: [0.0, 0.0, if free { 1.0 } else { 0.0 }, 0.0],
            start: Instant::now(),
            scale,
            hits: HitAreas::default(),
            lens: LensCache::new(),
            pending_confirm: None,
        }
    }

    fn flash(&mut self, msg: impl Into<String>) {
        self.notice = msg.into();
        self.notice_until = Some(Instant::now() + std::time::Duration::from_secs(2));
    }

    fn expand(&mut self) {
        self.mode = if self.mode == ViewMode::Compact {
            ViewMode::Detail
        } else {
            ViewMode::Compact
        };
    }
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn fill_round(pix: &mut Pixmap, rect: RectF, r: f32, rgba: Rgba) {
    if let Some(path) = rounded_rect_path(rect.x, rect.y, rect.w, rect.h, r) {
        let mut paint = Paint::default();
        paint.set_color_rgba8(rgba.0, rgba.1, rgba.2, rgba.3);
        paint.anti_alias = true;
        pix.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn stroke_round(pix: &mut Pixmap, rect: RectF, r: f32, width: f32, rgba: Rgba) {
    if let Some(path) = rounded_rect_path(rect.x, rect.y, rect.w, rect.h, r) {
        let mut paint = Paint::default();
        paint.set_color_rgba8(rgba.0, rgba.1, rgba.2, rgba.3);
        paint.anti_alias = true;
        let stroke = Stroke { width, ..Stroke::default() };
        pix.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_arc(pix: &mut Pixmap, cx: f32, cy: f32, r: f32, start_deg: f32, end_deg: f32, width: f32, rgba: Rgba) {
    let steps = 24;
    let mut pb = PathBuilder::new();
    for i in 0..=steps {
        let a = (start_deg + (end_deg - start_deg) * (i as f32 / steps as f32)).to_radians();
        let px = cx + r * a.cos();
        let py = cy + r * a.sin();
        if i == 0 {
            pb.move_to(px, py);
        } else {
            pb.line_to(px, py);
        }
    }
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(rgba.0, rgba.1, rgba.2, rgba.3);
        paint.anti_alias = true;
        let stroke = Stroke { width, line_cap: LineCap::Round, ..Stroke::default() };
        pix.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_line(pix: &mut Pixmap, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, rgba: Rgba) {
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y0);
    pb.line_to(x1, y1);
    if let Some(path) = pb.finish() {
        let mut paint = Paint::default();
        paint.set_color_rgba8(rgba.0, rgba.1, rgba.2, rgba.3);
        paint.anti_alias = true;
        let stroke = Stroke { width, line_cap: LineCap::Round, ..Stroke::default() };
        pix.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_text(pix: &mut Pixmap, font: &Font, text: &str, x: f32, baseline_y: f32, size: f32, rgba: Rgba) -> f32 {
    let pw = pix.width() as i32;
    let ph = pix.height() as i32;
    let data = pix.pixels_mut();
    let mut pen_x = x;
    let alpha_scale = rgba.3 as f32 / 255.0;
    for ch in text.chars() {
        let (metrics, bitmap) = font.rasterize(ch, size);
        let gx0 = (pen_x + metrics.xmin as f32).round() as i32;
        let gy0 = (baseline_y - metrics.height as f32 - metrics.ymin as f32).round() as i32;
        for row in 0..metrics.height {
            let py = gy0 + row as i32;
            if py < 0 || py >= ph {
                continue;
            }
            for col in 0..metrics.width {
                let px = gx0 + col as i32;
                if px < 0 || px >= pw {
                    continue;
                }
                let cov = (bitmap[row * metrics.width + col] as f32 / 255.0) * alpha_scale;
                if cov <= 0.004 {
                    continue;
                }
                let idx = (py * pw + px) as usize;
                let dst = data[idx];
                let inv = 1.0 - cov;
                let r = (rgba.0 as f32 * cov + dst.red() as f32 * inv).round().min(255.0) as u8;
                let g = (rgba.1 as f32 * cov + dst.green() as f32 * inv).round().min(255.0) as u8;
                let b = (rgba.2 as f32 * cov + dst.blue() as f32 * inv).round().min(255.0) as u8;
                let a = (255.0 * cov + dst.alpha() as f32 * inv).round().min(255.0) as u8;
                data[idx] = PremultipliedColorU8::from_rgba(r, g, b, a).unwrap();
            }
        }
        pen_x += metrics.advance_width;
    }
    pen_x
}

fn text_width(font: &Font, text: &str, size: f32) -> f32 {
    text.chars().map(|c| font.metrics(c, size).advance_width).sum()
}

fn truncate_to_width(font: &Font, text: &str, size: f32, max_w: f32) -> String {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if text_width(font, &clean, size) <= max_w {
        return clean;
    }
    let mut out = String::new();
    for ch in clean.chars() {
        let mut next = out.clone();
        next.push(ch);
        next.push('…');
        if text_width(font, &next, size) > max_w {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

fn wrap_two_lines(font: &Font, text: &str, size: f32, max_w: f32) -> (String, String) {
    let clean = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.is_empty() {
        return (String::new(), String::new());
    }
    let mut first = String::new();
    let mut rest = Vec::new();
    let mut full = false;
    for word in clean.split(' ') {
        if !full {
            let cand = if first.is_empty() { word.to_string() } else { format!("{first} {word}") };
            if text_width(font, &cand, size) <= max_w {
                first = cand;
                continue;
            }
            full = true;
        }
        rest.push(word);
    }
    let second = if rest.is_empty() {
        String::new()
    } else {
        truncate_to_width(font, &rest.join(" "), size, max_w)
    };
    (first, second)
}

fn draw_cute_glider(pix: &mut Pixmap, x: f32, y: f32, width: f32, t: f32, phase: &str, level: f32, docked: f32) {
    let sc = width / 144.0;
    let bob = width * 0.025 * (2.0 * t).sin();
    let thinking = if phase == "thinking" { 1.0 } else { 0.0 };
    let angle_deg = (1.0 - thinking) * 2.8 * (1.4 * t).sin() + thinking * 8.0 * (3.0 * t).sin();
    let lift = 6.0 * (t * 2.0).sin() + level * 12.0;

    let xf = Transform::from_scale(sc, sc)
        .post_rotate(angle_deg)
        .post_translate(x, y + bob);

    if docked > 0.01 {
        let mut sb = PathBuilder::new();
        sb.move_to(0.0, -20.0);
        for sign in [1.0f32, -1.0] {
            sb.cubic_to(28.0 * sign, -20.0, 46.0 * sign, -14.0, 68.0 * sign, -27.0 - lift);
            sb.quad_to(75.0 * sign, -30.0 - lift, 71.0 * sign, -23.0 - lift);
            sb.quad_to(52.0 * sign, 0.0, 48.0 * sign, 15.0);
            sb.quad_to(47.0 * sign, 20.0, 42.0 * sign, 18.0);
            sb.line_to(28.0 * sign, 14.0);
            sb.quad_to(13.0 * sign, 29.0, 0.0, 28.0);
            sb.line_to(0.0, -20.0);
        }
        if let Some(sil) = sb.finish() {
            for (sw, offset, alpha) in [(13.0f32, 5.0f32, 22.0f32), (8.0, 3.0, 44.0), (3.5, 1.0, 145.0)] {
                let mut paint = Paint::default();
                paint.set_color_rgba8(SHADOW_INK.0, SHADOW_INK.1, SHADOW_INK.2, (alpha * docked) as u8);
                paint.anti_alias = true;
                let stroke = Stroke { width: sw, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
                pix.stroke_path(&sil, &paint, &stroke, xf.pre_translate(0.0, offset), None);
            }
        }
    }

    for side in [-1.0f32, 1.0] {
        let sxf = xf.pre_scale(side, 1.0);
        let mut ub = PathBuilder::new();
        ub.move_to(12.0, -10.0);
        ub.line_to(71.0, -25.0 - lift);
        ub.quad_to(52.0, 0.0, 48.0, 15.0);
        ub.quad_to(47.0, 20.0, 42.0, 18.0);
        ub.line_to(12.0, 8.0);
        ub.close();
        if let Some(p) = ub.finish() {
            let mut paint = Paint::default();
            paint.set_color_rgba8(UNDERSIDE.0, UNDERSIDE.1, UNDERSIDE.2, 255);
            paint.anti_alias = true;
            pix.fill_path(&p, &paint, FillRule::Winding, sxf, None);
        }

        let mut fb = PathBuilder::new();
        fb.move_to(16.0, 12.0);
        fb.line_to(44.0, 18.0);
        fb.line_to(35.0, 1.0);
        fb.close();
        if let Some(p) = fb.finish() {
            let mut paint = Paint::default();
            paint.set_color_rgba8(FOLD.0, FOLD.1, FOLD.2, 255);
            paint.anti_alias = true;
            pix.fill_path(&p, &paint, FillRule::Winding, sxf, None);
        }

        let mut wb = PathBuilder::new();
        wb.move_to(0.0, -20.0);
        wb.cubic_to(28.0, -20.0, 46.0, -14.0, 68.0, -27.0 - lift);
        wb.quad_to(75.0, -30.0 - lift, 71.0, -23.0 - lift);
        wb.cubic_to(57.0, -4.0, 43.0, -1.0, 28.0, 16.0);
        wb.quad_to(13.0, 29.0, 0.0, 28.0);
        wb.close();
        if let Some(p) = wb.finish() {
            let mut paint = Paint::default();
            paint.set_color_rgba8(INK.0, INK.1, INK.2, 255);
            paint.anti_alias = true;
            pix.fill_path(&p, &paint, FillRule::Winding, sxf, None);
        }
    }

    if let Some(body) = rounded_rect_path(-27.0, -20.0, 54.0, 48.0, 24.0) {
        let mut paint = Paint::default();
        paint.set_color_rgba8(INK.0, INK.1, INK.2, 255);
        paint.anti_alias = true;
        pix.fill_path(&body, &paint, FillRule::Winding, xf, None);
    }

    let blink = ((t % 4.7) - 3.8).abs() * 9.0;
    let blink = blink.clamp(0.13, 1.0);
    let gaze = thinking * 3.0 * (t * 3.0).sin() + (1.0 - thinking) * 1.3 * (t * 0.88).sin();
    let eye_col = match phase {
        "review" | "proposal" => EYE_OK,
        "error" => EYE_ERR,
        _ => EYE_DARK,
    };
    let eye_h = match phase {
        "listening" => 18.0,
        "proposal" => 19.0,
        "error" => 8.0,
        _ => 15.0,
    } * blink;
    let eye_w = 7.5 + 1.5 * docked;
    for sign in [-1.0f32, 1.0] {
        if let Some(ep) = rounded_rect_path(sign * 12.0 + gaze - eye_w * 0.5, 3.0 - eye_h * 0.5, eye_w, eye_h, eye_w * 0.5) {
            let mut paint = Paint::default();
            paint.set_color_rgba8(eye_col.0, eye_col.1, eye_col.2, 255);
            paint.anti_alias = true;
            pix.fill_path(&ep, &paint, FillRule::Winding, xf, None);
        }
    }
}

fn draw_waveform(pix: &mut Pixmap, x: f32, cy: f32, t: f32, intensity: f32, phase: &str, s: f32) {
    for i in 0..11 {
        let fi = i as f32;
        let beat = (0.55 + 0.45 * (6.0 * t + fi * 1.96).sin()) * ((fi + 1.0) * PI / 12.0).sin();
        let mut h = 3.0 + (9.0 + 21.0 * intensity) * beat;
        if phase == "thinking" {
            h = 3.0 + 14.0 * (t * 5.0 - fi * 0.57).sin().max(0.0).powi(4);
        } else if phase == "idle" {
            h = 3.0 + 6.0 * beat;
        }
        let hs = h * s * 0.72;
        let col = if matches!(phase, "listening" | "speaking") {
            (LIVE.0, LIVE.1, LIVE.2, 235)
        } else {
            (INK.0, INK.1, INK.2, 225)
        };
        fill_round(pix, RectF { x: x + fi * 4.5 * s, y: cy - hs * 0.5, w: 2.6 * s, h: hs }, 1.3 * s, col);
    }
}

fn draw_liquid_shell(pix: &mut Pixmap, rect: RectF, radius: f32, lens_rgb: Option<(&[u8], usize, usize)>, s: f32, bottom: bool) {
    for n in (1..=12).rev() {
        let nf = n as f32 * s * 1.15;
        let a = (4 + (12 - n) / 2) as u8;
        fill_round(
            pix,
            RectF {
                x: rect.x - nf * 0.9,
                y: rect.y + 4.0 * s - nf * 0.7,
                w: rect.w + nf * 1.8,
                h: rect.h + nf * 1.65,
            },
            radius + nf * 0.85,
            (5, 7, 9, a),
        );
    }

    if let Some((rgb, lw, lh)) = lens_rgb {
        let pw = pix.width() as i32;
        let ph = pix.height() as i32;
        let x0 = rect.x.floor() as i32;
        let y0 = rect.y.floor() as i32;
        let x1 = (rect.x + rect.w).ceil() as i32;
        let y1 = (rect.y + rect.h).ceil() as i32;
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        let hw = rect.w * 0.5;
        let hh = rect.h * 0.5;
        let r = radius.min(hw).min(hh);
        let data = pix.pixels_mut();

        for py in y0.max(0)..y1.min(ph) {
            let fy = ((py as f32 + 0.5 - rect.y + if bottom { FULL * s - rect.h } else { 0.0 }) / (FULL * s) * (lh as f32 - 1.0))
                .clamp(0.0, (lh - 1) as f32);
            let sy0 = fy.floor() as usize;
            let sy1 = (sy0 + 1).min(lh - 1);
            let ty = fy - sy0 as f32;
            let ady = (py as f32 + 0.5 - cy).abs() - (hh - r);

            for px in x0.max(0)..x1.min(pw) {
                let adx = (px as f32 + 0.5 - cx).abs() - (hw - r);
                let dist = adx.max(0.0).hypot(ady.max(0.0)) + adx.max(ady).min(0.0) - r;
                if dist > 1.0 {
                    continue;
                }
                let cov = (0.5 - dist).clamp(0.0, 1.0);
                if cov <= 0.002 {
                    continue;
                }
                let fx = ((px as f32 + 0.5 - rect.x) / rect.w * (lw as f32 - 1.0)).clamp(0.0, (lw - 1) as f32);
                let sx0 = fx.floor() as usize;
                let sx1 = (sx0 + 1).min(lw - 1);
                let tx = fx - sx0 as f32;

                let p00 = (sy0 * lw + sx0) * 3;
                let p10 = (sy0 * lw + sx1) * 3;
                let p01 = (sy1 * lw + sx0) * 3;
                let p11 = (sy1 * lw + sx1) * 3;

                let mut srgb = [0.0f32; 3];
                for c in 0..3 {
                    let top = rgb[p00 + c] as f32 + (rgb[p10 + c] as f32 - rgb[p00 + c] as f32) * tx;
                    let bot = rgb[p01 + c] as f32 + (rgb[p11 + c] as f32 - rgb[p01 + c] as f32) * tx;
                    let sample = top + (bot - top) * ty;
                    let v = (py as f32 - rect.y) / rect.h;
                    let u = (px as f32 - rect.x) / rect.w;
                    let gleam = 42.0 * (1.0 - v).powi(4) * (1.0 - u)
                        + 31.0 * v.powi(5) * u
                        + 52.0 * (1.0 + dist / (6.0 * s)).max(0.0).powi(2);
                    srgb[c] = (sample + gleam).min(255.0);
                }

                let idx = (py * pw + px) as usize;
                let dst = data[idx];
                let inv = 1.0 - cov;
                let rr = (srgb[0] * cov + dst.red() as f32 * inv).round().min(255.0) as u8;
                let gg = (srgb[1] * cov + dst.green() as f32 * inv).round().min(255.0) as u8;
                let bb = (srgb[2] * cov + dst.blue() as f32 * inv).round().min(255.0) as u8;
                let aa = (255.0 * cov + dst.alpha() as f32 * inv).round().min(255.0) as u8;
                data[idx] = PremultipliedColorU8::from_rgba(rr, gg, bb, aa).unwrap();
            }
        }
    }

    let tint_a = if let Some((rgb, lw, lh)) = lens_rgb {
        let step = ((lw * lh) / 64).max(1);
        let (mut sum, mut cnt) = (0.0f32, 0.0f32);
        for i in (0..lw * lh).step_by(step) {
            let bi = i * 3;
            sum += 0.213 * rgb[bi] as f32 + 0.715 * rgb[bi + 1] as f32 + 0.072 * rgb[bi + 2] as f32;
            cnt += 1.0;
        }
        let avg = sum / cnt.max(1.0);
        (132.0 + 60.0 * avg / 255.0) as u8
    } else {
        195
    };
    fill_round(pix, rect, radius, (GLASS_TINT.0, GLASS_TINT.1, GLASS_TINT.2, tint_a));

    for (inset, opacity, thick) in [(4.0f32, 10u8, 5.0f32), (1.6, 27, 1.0), (0.55, 114, 1.1)] {
        let ins = inset * s;
        stroke_round(
            pix,
            RectF { x: rect.x + ins, y: rect.y + ins, w: rect.w - ins * 2.0, h: rect.h - ins * 2.0 },
            (radius - ins).max(0.0),
            thick * s,
            (255, 255, 255, opacity),
        );
    }

    let glint = (255, 255, 255, 195);
    let len = (rect.w * 0.19).min((rect.w - radius * 2.0).max(0.0) * 0.5);
    let gw = 1.25 * s;
    draw_arc(pix, rect.x + radius, rect.y + radius, radius - 0.5 * s, 180.0, 249.0, gw, glint);
    draw_line(pix, rect.x + radius, rect.y + 0.5 * s, rect.x + radius + len, rect.y + 0.5 * s, gw, glint);
    draw_arc(pix, rect.x + rect.w - radius, rect.y + rect.h - radius, radius - 0.5 * s, 0.0, 62.0, gw, glint);
    draw_line(pix, rect.x + rect.w - radius, rect.y + rect.h - 0.5 * s, rect.x + rect.w - radius - len * 0.7, rect.y + rect.h - 0.5 * s, gw, glint);
}

unsafe fn render_frame(hwnd: HWND, st: &mut UiState) -> (Pixmap, i32, i32) {
    let dpi = GetDpiForWindow(hwnd);
    if dpi > 0 {
        st.scale = dpi as f32 / 96.0;
    }
    let s = st.scale;
    let dt = st.tick.elapsed().as_secs_f32().min(0.05);
    st.tick = Instant::now();
    let t = st.start.elapsed().as_secs_f32();

    // Sample LIVE engine state
    let live = st.shared.harness.status();
    let voice_ui = st.shared.voice.ui_state();
    let listening = st.shared.voice.is_listening();
    let speaking = st.shared.voice.speech_guard().is_speaking();
    let free_mouse = !st.shared.config.read().pointer_independent_mode;

    if live.running {
        if st.run_started.is_none() {
            st.run_started = Some(Instant::now());
        }
    } else {
        st.run_started = None;
    }
    let run_secs = st.run_started.map_or(0, |rs| rs.elapsed().as_secs());

    let has_error = !live.running && live.status_text.starts_with("Error:");
    let has_confirm = st.pending_confirm.is_some();
    let phase = if has_confirm {
        Phase::Confirm
    } else if listening {
        Phase::Listening
    } else if speaking {
        Phase::Speaking
    } else if live.running {
        match live.activity {
            Activity::Acting => Phase::Acting,
            _ => Phase::Thinking,
        }
    } else if has_error {
        Phase::Error
    } else {
        Phase::Idle
    };

    let target = if st.mode == ViewMode::Detail { FULL } else { HEADER };
    st.height += (target - st.height) * (1.0 - (-19.0 * dt).exp());
    if (st.height - target).abs() < 0.4 {
        st.height = target;
    }
    let h = st.height;
    let width = ((WIDTH + PAD_X * 2.0) * s).ceil() as i32;
    let height = ((h + PAD_TOP + PAD_BOT) * s).ceil() as i32;

    let mut work = RECT::default();
    if SystemParametersInfoW(
        SPI_GETWORKAREA,
        0,
        Some(std::ptr::addr_of_mut!(work).cast()),
        SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
    )
    .is_err()
    {
        work.right = GetSystemMetrics(SM_CXSCREEN);
        work.bottom = GetSystemMetrics(SM_CYSCREEN);
    }
    let x = (work.left + work.right - width) / 2;
    let y = if st.bottom { work.bottom - height } else { work.top + (10.0 * s) as i32 };

    if st.shot_mode && st.shot_started.elapsed().as_secs() >= 45 {
        set_shot_mode(hwnd, st, false);
    }

    let left = x + (PAD_X * s).round() as i32;
    let top = y + (PAD_TOP * s).round() as i32 - if st.bottom { ((FULL - h) * s).round() as i32 } else { 0 };
    let w = (WIDTH * s).round() as i32;
    let full = (FULL * s).round() as i32;

    let lens = &mut st.lens;
    if !st.shot_mode && lens.last_sample.is_none_or(|i| i.elapsed().as_millis() >= 48) {
        lens.last_sample = Some(Instant::now());
        if let Some(raw) = sample_desktop_bgra(hwnd, left, top, w, full) {
            let (lw, lh) = (WIDTH as usize / 2, FULL as usize / 2);
            let mut small = Vec::with_capacity(lw * lh * 4);
            for j in 0..lh {
                for i in 0..lw {
                    let p = (((2 * j + 1) * full as usize / (2 * lh)) * w as usize + (2 * i + 1) * w as usize / (2 * lw)) * 4;
                    small.extend_from_slice(&raw[p..p + 4]);
                }
            }
            if small != lens.previous {
                let processed = render_liquid_glass(&small, lw, lh, 16.0, lens);
                lens.target = processed;
                lens.previous = small;
                if lens.last_frame.is_empty() {
                    lens.last_frame.clone_from(&lens.target);
                }
            }
        }
    }
    let mix = 1.0 - (-15.0 * dt).exp();
    for (a, b) in lens.last_frame.iter_mut().zip(&lens.target) {
        let gap = *b as f32 - *a as f32;
        *a = (*a as f32 + gap.signum() * (gap.abs() * mix).ceil()) as u8;
    }
    let glass = (!lens.last_frame.is_empty()).then_some((lens.last_frame.as_slice(), lens.w, lens.h));

    let mut canvas = Pixmap::new(width as u32, height as u32).unwrap();
    let p = &mut canvas;
    let xx = |u: f32| (PAD_X + u) * s;
    let yy = |v: f32| (PAD_TOP + v) * s;
    let rect = |u, v, w: f32, h: f32| RectF { x: xx(u), y: yy(v), w: w * s, h: h * s };
    let mut cursor = POINT::default();
    let _ = GetCursorPos(&mut cursor);
    let (mx, my) = ((cursor.x - x) as f32, (cursor.y - y) as f32);
    let over = |r: RectF| r.contains(mx, my);
    let label = |p: &mut Pixmap, txt: &str, u, v, size: f32, bold: bool, c| {
        draw_text(p, if bold { font_bold() } else { font_reg() }, txt, xx(u), yy(v), size * s, c);
    };
    let center = |p: &mut Pixmap, txt: &str, u: f32, v, size: f32, c| {
        label(p, txt, u - text_width(font_bold(), txt, size * s) / (2.0 * s), v, size, true, c);
    };
    let line = |p: &mut Pixmap, u, v, a, b, width: f32, c| draw_line(p, xx(u), yy(v), xx(a), yy(b), width * s, c);

    let accent = match phase {
        Phase::Error => (255, 178, 164, 255),
        Phase::Confirm => (255, 223, 167, 255),
        _ => MINT,
    };
    let level = if listening {
        (voice_ui.rms_level * 4.5).clamp(0.18, 1.0)
    } else if speaking {
        (0.56 + 0.28 * (t * 8.0).sin() + 0.16 * (t * 17.0).cos()).clamp(0.0, 1.0)
    } else {
        0.0
    };

    draw_liquid_shell(p, rect(0.0, 0.0, WIDTH, h), 34.0 * s, glass, s, st.bottom);

    let mut hits = HitAreas::default();
    hits.cycle_mode = Some(rect(0.0, 0.0, WIDTH, HEADER));
    draw_cute_glider(p, xx(43.0), yy(34.0), 54.0 * s, t, phase.art_phase(), level, 0.85);
    label(p, "GLIDE", 82.0, 29.0, 14.0, true, WHITE);
    fill_round(p, rect(136.0, 21.0, 6.0, 6.0), 3.0 * s, accent);
    label(p, phase.label(), 149.0, 29.0, 13.0, true, accent);

    let show_notice = st.notice_until.is_some_and(|u| Instant::now() < u) && !st.notice.is_empty();
    let raw_sub = if show_notice {
        st.notice.clone()
    } else {
        match phase {
            Phase::Idle => "Hold Alt+Shift+Space to talk".to_string(),
            Phase::Listening => {
                if !voice_ui.partial_transcript.is_empty() {
                    voice_ui.partial_transcript.clone()
                } else {
                    "Listening…".to_string()
                }
            }
            Phase::Thinking => format!("Planning · {}:{:02}", run_secs / 60, run_secs % 60),
            Phase::Acting => {
                if !live.tool_text.is_empty() { live.tool_text.clone() } else { "Working…".to_string() }
            }
            Phase::Speaking => "Speaking reply".to_string(),
            Phase::Confirm => st
                .pending_confirm
                .as_ref()
                .map(|c| format!("Confirm {}?", c.action))
                .unwrap_or_else(|| "Confirm action?".to_string()),
            Phase::Error => live.status_text.clone(),
        }
    };
    let stop = rect(324.0, 16.0, 36.0, 36.0);
    let sub_text = if over(stop) {
        "Stop · Esc".to_string()
    } else {
        truncate_to_width(font_reg(), &raw_sub, 12.0 * s, 168.0 * s)
    };
    label(p, &sub_text, 82.0, 49.0, 12.0, false, MIST);
    draw_waveform(p, xx(259.0), yy(34.0), t, level, phase.art_phase(), s);

    hits.stop_btn = Some(stop);
    fill_round(p, stop, 18.0 * s, (255, 255, 255, if over(stop) { 54 } else { 21 }));
    fill_round(p, rect(336.0, 28.0, 12.0, 12.0), 3.0 * s, WHITE);
    let arrow = if st.mode == ViewMode::Compact { 3.0 } else { -3.0 };
    if over(rect(371.0, 14.0, 40.0, 40.0)) {
        fill_round(p, rect(371.0, 14.0, 40.0, 40.0), 20.0 * s, (255, 255, 255, 24));
    }
    for dx in [-6.0, 6.0] {
        line(p, 391.0 + dx, 34.0 - arrow, 391.0, 34.0 + arrow, 1.8, WHITE);
    }

    if h > HEADER + 1.0 {
        let mut layer = Pixmap::new(width as u32, ((h + PAD_TOP - 10.0) * s).ceil() as u32).unwrap();
        let q = &mut layer;
        let ready = h > FULL - 4.0 && st.mode == ViewMode::Detail;
        let rule = (255, 255, 255, 35);
        line(q, 23.0, 68.0, 405.0, 68.0, 0.9, rule);

        let (section, body_text): (String, String) = match phase {
            Phase::Idle => {
                if !live.output_text.is_empty() {
                    ("LAST REPLY".into(), live.output_text.clone())
                } else {
                    ("VOICE INPUT".into(), "Hold Alt+Shift+Space or tap Mic below.".into())
                }
            }
            Phase::Listening => (
                "LIVE TRANSCRIPT".into(),
                if !voice_ui.partial_transcript.is_empty() {
                    voice_ui.partial_transcript.clone()
                } else {
                    "Listening for your command…".into()
                },
            ),
            Phase::Thinking => (
                "THINKING".into(),
                if !live.thinking_text.is_empty() {
                    live.thinking_text.clone()
                } else if !live.goal.is_empty() {
                    live.goal.clone()
                } else {
                    "Planning next action…".into()
                },
            ),
            Phase::Acting => (
                "ACTING".into(),
                if !live.tool_text.is_empty() { live.tool_text.clone() } else { "Executing desktop step…".into() },
            ),
            Phase::Speaking => (
                "REPLY".into(),
                if !live.output_text.is_empty() {
                    live.output_text.clone()
                } else if !live.draft_text.is_empty() {
                    live.draft_text.clone()
                } else {
                    "Speaking…".into()
                },
            ),
            Phase::Confirm => {
                if let Some(c) = &st.pending_confirm {
                    let hdr = format!("CONFIRM  /  {}", c.action.to_uppercase());
                    let msg = if !c.detail.is_empty() {
                        c.detail.clone()
                    } else if !c.target.is_empty() {
                        c.target.clone()
                    } else {
                        "Allow this action?".into()
                    };
                    (hdr, msg)
                } else {
                    ("CONFIRM".into(), "Allow this action?".into())
                }
            }
            Phase::Error => ("ERROR".into(), live.status_text.clone()),
        };

        label(q, &section, 24.0, 94.0, 10.5, true, accent);
        let (one, two) = wrap_two_lines(font_bold(), &body_text, 14.5 * s, 380.0 * s);
        label(q, &one, 24.0, 121.0, 14.5, true, WHITE);
        if phase == Phase::Confirm {
            for (i, caption) in ["Keep as Draft", "Approve"].iter().enumerate() {
                let u = 24.0 + i as f32 * 194.0;
                let r = rect(u, 134.0, 186.0, 33.0);
                let primary = i == 1;
                fill_round(
                    q,
                    r,
                    16.5 * s,
                    if primary {
                        if over(r) { WHITE } else { MINT }
                    } else {
                        (255, 255, 255, if over(r) { 48 } else { 23 })
                    },
                );
                center(q, caption, u + 93.0, 155.0, 12.0, if primary { DARK } else { WHITE });
                if ready {
                    if primary {
                        hits.approve_btn = Some(r);
                    } else {
                        hits.deny_btn = Some(r);
                    }
                }
            }
        } else if !two.is_empty() {
            label(q, &two, 24.0, 145.0, 13.0, false, MIST);
        }

        line(q, 23.0, 178.0, 405.0, 178.0, 0.9, rule);
        let states = [st.head_on, st.finger_on, free_mouse, listening];
        for (i, name) in ["Head tracking", "Finger tracking", "Free mouse", "Mic"].iter().enumerate() {
            let u = 67.0 + 98.0 * i as f32;
            let r = rect(u - 48.0, 182.0, 96.0, 62.0);
            let on = states[i];
            let k = &mut st.animation[i];
            *k += ((on as u8 as f32) - *k) * mix;
            if over(r) {
                fill_round(q, r, 15.0 * s, (255, 255, 255, 13));
            }
            fill_round(q, rect(u - 17.0, 193.0, 34.0, 19.0), 9.5 * s, if on { MINT } else { (255, 255, 255, 43) });
            fill_round(q, rect(u - 14.0 + 15.0 * *k, 196.0, 13.0, 13.0), 6.5 * s, if on { DARK } else { WHITE });
            center(q, name, u, 232.0, 11.0, if on { WHITE } else { MIST });
            if ready {
                match i {
                    0 => hits.head_chip = Some(r),
                    1 => hits.finger_chip = Some(r),
                    2 => hits.mouse_chip = Some(r),
                    _ => hits.mic_chip = Some(r),
                }
            }
        }

        let edge = rect(18.0, 246.0, 113.0, 31.0);
        let shot = rect(249.0, 246.0, 159.0, 31.0);
        if ready {
            hits.edge_btn = Some(edge);
            hits.shot_btn = Some(shot);
        }
        label(q, if st.bottom { "Dock at top" } else { "Dock at bottom" }, 25.0, 264.0, 11.0, false, if over(edge) { WHITE } else { MIST });
        center(q, "Esc to stop", 214.0, 264.0, 11.0, MIST);
        let capture = if st.shot_mode {
            format!("Capture on · {}s", 45u64.saturating_sub(st.shot_started.elapsed().as_secs()))
        } else {
            "Allow screenshots".into()
        };
        let offset = text_width(font_reg(), &capture, 11.0 * s) / s;
        label(q, &capture, 402.0 - offset, 264.0, 11.0, false, if st.shot_mode { MINT } else if over(shot) { WHITE } else { MIST });

        let mut paint = tiny_skia::PixmapPaint::default();
        paint.opacity = ((h - HEADER) / (FULL - HEADER)).powi(2);
        p.draw_pixmap(0, 0, layer.as_ref(), &paint, Transform::identity(), None);
    }

    st.hits = hits;
    (canvas, x, y)
}

unsafe fn present(hwnd: HWND, pix: &Pixmap, x: i32, y: i32) {
    let w = pix.width() as i32;
    let h = pix.height() as i32;
    let hdc_screen = GetDC(HWND::default());
    let hdc_mem = CreateCompatibleDC(hdc_screen);
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
    let dib = CreateDIBSection(hdc_mem, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).expect("dib");
    let old = SelectObject(hdc_mem, dib);

    let src = pix.data();
    let dst = std::slice::from_raw_parts_mut(bits as *mut u8, src.len());
    for i in (0..src.len()).step_by(4) {
        dst[i] = src[i + 2];
        dst[i + 1] = src[i + 1];
        dst[i + 2] = src[i];
        dst[i + 3] = src[i + 3];
    }

    let pt_dst = POINT { x, y };
    let size = SIZE { cx: w, cy: h };
    let pt_src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    let _ = UpdateLayeredWindow(hwnd, hdc_screen, Some(&pt_dst), Some(&size), hdc_mem, Some(&pt_src), COLORREF(0), Some(&blend), ULW_ALPHA);
    let _ = SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);

    SelectObject(hdc_mem, old);
    let _ = DeleteObject(dib);
    let _ = DeleteDC(hdc_mem);
    ReleaseDC(HWND::default(), hdc_screen);
}

unsafe fn set_shot_mode(hwnd: HWND, st: &mut UiState, enabled: bool) {
    let affinity = if enabled { WDA_NONE } else { WDA_EXCLUDEFROMCAPTURE };
    if SetWindowDisplayAffinity(hwnd, affinity).is_ok() {
        st.shot_mode = enabled;
        st.shot_started = Instant::now();
        st.lens.last_sample = None;
    }
}

fn chord_down(chord: u32, down: impl Fn(i32) -> bool) -> bool {
    let vk = (chord >> 16) as i32;
    let mods = chord & 0xFFFF;
    if vk != 0 && !down(vk) {
        return false;
    }
    if (mods & MOD_ALT.0) != 0 && !down(0x12) {
        return false;
    }
    if (mods & MOD_SHIFT.0) != 0 && !down(0x10) {
        return false;
    }
    true
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        MSG_CLOSE_UI => {
            let _ = UnregisterHotKey(hwnd, HOTKEY_TALK_ID);
            let _ = KillTimer(hwnd, TIMER_ANIM_ID);
            let _ = KillTimer(hwnd, TIMER_HOLD_ID);
            let _ = ShowWindow(hwnd, SW_HIDE);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_HOTKEY => {
            if wparam.0 as i32 == HOTKEY_TALK_ID {
                if let Some(lock) = UI_STATE.get() {
                    let mut st = lock.lock().unwrap();
                    let hold = st.shared.config.read().hotkeys.hold_to_talk;
                    if hold {
                        if HELD_CHORD.load(Ordering::Relaxed) == 0 && SetTimer(hwnd, TIMER_HOLD_ID, 16, None) != 0 {
                            HELD_CHORD.store(lparam.0 as u32, Ordering::Relaxed);
                            if !st.shared.voice.is_listening() {
                                st.shared.voice.start_listening();
                                st.shared.hub.send(glide_core::SteerEvent::prepare_session(""));
                            }
                        }
                    } else {
                        let on = st.shared.voice.toggle_listening();
                        if on {
                            st.shared.hub.send(glide_core::SteerEvent::prepare_session(""));
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_TIMER => {
            if wparam.0 == TIMER_HOLD_ID {
                let chord = HELD_CHORD.load(Ordering::Relaxed);
                if chord != 0 && !chord_down(chord, |vk| GetAsyncKeyState(vk) < 0) {
                    HELD_CHORD.store(0, Ordering::Relaxed);
                    let _ = KillTimer(hwnd, TIMER_HOLD_ID);
                    if let Some(lock) = UI_STATE.get() {
                        let st = lock.lock().unwrap();
                        st.shared.voice.finish_listening();
                    }
                }
            } else if wparam.0 == TIMER_ANIM_ID {
                if let Some(lock) = UI_STATE.get() {
                    let mut st = lock.lock().unwrap();
                    let (pix, x, y) = render_frame(hwnd, &mut st);
                    drop(st);
                    present(hwnd, &pix, x, y);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            if let Some(lock) = UI_STATE.get() {
                let mut st = lock.lock().unwrap();
                let hit = |area: Option<RectF>| area.is_some_and(|r| r.contains(x, y));
                let b = &st.hits;
                if hit(b.stop_btn) {
                    if let Some(c) = st.pending_confirm.take() {
                        let _ = c.reply.send(false);
                    }
                    st.shared.hub.request_cancel();
                    st.shared.voice.speech_guard().cancel_on_barge_in();
                    st.shared.voice.stop_listening();
                    st.flash("Stopped");
                } else if hit(b.approve_btn) {
                    if let Some(c) = st.pending_confirm.take() {
                        let _ = c.reply.send(true);
                        st.flash("Approved");
                    }
                } else if hit(b.deny_btn) {
                    if let Some(c) = st.pending_confirm.take() {
                        let _ = c.reply.send(false);
                        st.flash("Kept as draft");
                    }
                } else if hit(b.shot_btn) {
                    let enabled = !st.shot_mode;
                    set_shot_mode(hwnd, &mut st, enabled);
                } else if hit(b.edge_btn) {
                    st.bottom = !st.bottom;
                    st.lens.last_sample = None;
                } else if hit(b.head_chip) {
                    st.head_on = !st.head_on;
                    let on = st.head_on;
                    st.flash(if on { "Head tracking ready (connect sidecar)" } else { "Head tracking off" });
                } else if hit(b.finger_chip) {
                    st.finger_on = !st.finger_on;
                    let on = st.finger_on;
                    st.flash(if on { "Finger tracking ready (connect sidecar)" } else { "Finger tracking off" });
                } else if hit(b.mouse_chip) {
                    let now_free = {
                        let mut c = st.shared.config.write();
                        c.pointer_independent_mode = !c.pointer_independent_mode;
                        !c.pointer_independent_mode
                    };
                    st.flash(if now_free { "Free mouse ON" } else { "Mouse kept free (UIA only)" });
                } else if hit(b.mic_chip) {
                    let on = st.shared.voice.toggle_listening();
                    if on {
                        st.shared.hub.send(glide_core::SteerEvent::prepare_session(""));
                    }
                } else if hit(b.cycle_mode) {
                    st.expand();
                }
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            if let Some(lock) = UI_STATE.get() {
                let mut st = lock.lock().unwrap();
                match wparam.0 as u32 {
                    0x1B => {
                        st.shared.hub.request_cancel();
                        st.shared.voice.stop_listening();
                        st.flash("Stopped");
                    }
                    0x42 => st.bottom = !st.bottom,
                    0x53 => {
                        let enabled = !st.shot_mode;
                        set_shot_mode(hwnd, &mut st, enabled);
                    }
                    _ => {}
                }
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = UnregisterHotKey(hwnd, HOTKEY_TALK_ID);
            let _ = KillTimer(hwnd, TIMER_ANIM_ID);
            let _ = KillTimer(hwnd, TIMER_HOLD_ID);
            UI_HWND.store(0, Ordering::Release);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn spawn(shared: Arc<GlideUiShared>) -> Result<()> {
    let scale = unsafe { (GetDpiForSystem() as f32 / 96.0).max(1.0) };
    let _ = UI_STATE.set(Mutex::new(UiState::new(Arc::clone(&shared), scale)));
    let quit = Arc::clone(&shared.quit);

    std::thread::Builder::new()
        .name("glide-glass-ui".into())
        .spawn(move || unsafe {
            let hinst = GetModuleHandleW(None).unwrap();
            let class_name = wide("GLIDELiveGlassUi");
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wnd_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
                PCWSTR(class_name.as_ptr()),
                PCWSTR(wide("GLIDE").as_ptr()),
                WS_POPUP,
                0,
                0,
                100,
                100,
                None,
                None,
                hinst,
                None,
            )
            .expect("CreateWindowExW");

            UI_HWND.store(hwnd.0 as isize, Ordering::Release);
            let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            // Global Alt+Shift+Space hold-to-talk hotkey
            let _ = RegisterHotKey(hwnd, HOTKEY_TALK_ID, MOD_ALT | MOD_SHIFT | MOD_NOREPEAT, 0x20);
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetTimer(hwnd, TIMER_ANIM_ID, 16, None);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            quit.store(true, Ordering::Release);
        })?;
    Ok(())
}

pub fn request_confirm(action: &str, target: &str, detail: &str, hub: &SteeringHub) -> bool {
    let Some(lock) = UI_STATE.get() else {
        return false;
    };
    let (tx, rx) = std::sync::mpsc::channel();
    {
        let mut st = lock.lock().unwrap();
        st.mode = ViewMode::Detail;
        st.pending_confirm = Some(PendingConfirm {
            action: action.to_string(),
            target: target.to_string(),
            detail: detail.to_string(),
            reply: tx,
        });
    }
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(80)) {
            Ok(approved) => return approved,
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return false,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if hub.is_cancelled() {
                    if let Ok(mut st) = lock.lock() {
                        st.pending_confirm = None;
                    }
                    return false;
                }
            }
        }
    }
}

pub fn shutdown() {
    let raw = UI_HWND.load(Ordering::Acquire);
    if raw != 0 {
        unsafe {
            let _ = PostMessageW(HWND(raw as *mut _), MSG_CLOSE_UI, WPARAM(0), LPARAM(0));
        }
    }
}
