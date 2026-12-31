//! Standalone interactive preview of the GLIDE Floating Liquid-Glass UI.
//! - Exact cute GLIDE manta glider logo (ported from ai/src/island/art.py)
//! - Smooth bilinear optical liquid-glass lens (chromatic dispersion + Gaussian blur + saturate 165%)
//! - Identical glass material, glider position & typography across Float / Compact / Detail
//! - Built-in "Shot" toggle: freezes the current refracted glass frame & disables WDA_EXCLUDEFROMCAPTURE
//!   so Windows Snipping Tool / PrintScreen can screenshot it cleanly.
//! - Preview states via keyboard 1-7 (1=Ready, 2=Listening, 3=Thinking, 4=Acting, 5=Speaking, 6=Confirm, 7=Error).

use fontdue::{Font, FontSettings};
use std::f32::consts::PI;
use std::sync::{Mutex, OnceLock};
use std::time::Instant;
use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PremultipliedColorU8, Stroke,
    Transform,
};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC,
    SelectObject, AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    DIB_RGB_COLORS, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForSystem, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, GetSystemMetrics,
    GetWindowDisplayAffinity, KillTimer, LoadCursorW, PostQuitMessage, RegisterClassW, SetTimer,
    SetWindowDisplayAffinity, SetWindowPos, ShowWindow, TranslateMessage, UpdateLayeredWindow,
    CS_HREDRAW, CS_VREDRAW, HWND_TOPMOST, IDC_ARROW, MSG, SM_CXSCREEN, SWP_NOACTIVATE,
    SW_SHOW, ULW_ALPHA, WDA_EXCLUDEFROMCAPTURE, WDA_NONE, WM_DESTROY, WM_KEYDOWN, WM_LBUTTONDOWN,
    WM_MOUSEMOVE, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

// --- Exact GLIDE palette (ai/src/island/art.py) ---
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

const PAD_X: f32 = 18.0;
const PAD_TOP: f32 = 12.0;
const PAD_BOT: f32 = 22.0;

const FLOAT_W: f32 = 148.0;
const FLOAT_H: f32 = 86.0;
const COMPACT_W: f32 = 380.0;
const COMPACT_H: f32 = 52.0;
const DETAIL_W: f32 = 440.0;
const DETAIL_H: f32 = 166.0;
const CONFIRM_EXTRA_H: f32 = 42.0;

const TIMER_ANIM_ID: usize = 1;

static FONT_REG: OnceLock<Font> = OnceLock::new();
static FONT_BOLD: OnceLock<Font> = OnceLock::new();
static STATE: OnceLock<Mutex<UiState>> = OnceLock::new();

fn font_reg() -> &'static Font {
    FONT_REG.get_or_init(|| {
        let bytes = include_bytes!("../../buadive-engine/assets/fonts/Inter-Regular.ttf");
        Font::from_bytes(bytes.as_slice(), FontSettings::default()).expect("Inter-Regular.ttf")
    })
}

fn font_bold() -> &'static Font {
    FONT_BOLD.get_or_init(|| {
        let bytes = include_bytes!("../../buadive-engine/assets/fonts/Inter-SemiBold.ttf");
        Font::from_bytes(bytes.as_slice(), FontSettings::default()).expect("Inter-SemiBold.ttf")
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewMode {
    Float,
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
    fn from_key(vk: u32) -> Option<Self> {
        match vk {
            0x31 => Some(Phase::Idle),
            0x32 => Some(Phase::Listening),
            0x33 => Some(Phase::Thinking),
            0x34 => Some(Phase::Acting),
            0x35 => Some(Phase::Speaking),
            0x36 => Some(Phase::Confirm),
            0x37 => Some(Phase::Error),
            _ => None,
        }
    }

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

    fn detail(self) -> &'static str {
        match self {
            Phase::Idle => "Hold Alt+Shift+Space to speak",
            Phase::Listening => "\"Open MS Paint and draw a house...\"",
            Phase::Thinking => "Planning next step · Gemini Helium",
            Phase::Acting => "Drawing strokes in MS Paint",
            Phase::Speaking => "Checkmate! Played Qe7# against Grook.",
            Phase::Confirm => "Send WhatsApp message to Siam?",
            Phase::Error => "UIA timeout — retrying via screenshot",
        }
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl Rect {
    fn contains(self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

#[derive(Default)]
struct HitAreas {
    cycle_mode: Option<Rect>,
    float_btn: Option<Rect>,
    shot_btn: Option<Rect>,
    stop_btn: Option<Rect>,
    head_chip: Option<Rect>,
    finger_chip: Option<Rect>,
    mouse_chip: Option<Rect>,
    mic_chip: Option<Rect>,
    approve_btn: Option<Rect>,
    deny_btn: Option<Rect>,
}

struct LensCache {
    w: usize,
    h: usize,
    r_key: i32,
    field: Vec<(f32, f32)>,
    last_frame: Vec<u8>,
    last_region: (i32, i32, i32, i32),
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
            last_region: (0, 0, 0, 0),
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
                // Exact lens.py bezel bend strength (-45.0) for unmistakable curved glass refraction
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

    // Exact 19-tap Gaussian kernel (sigma = 3.0) matching ai/src/island/lens.py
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
    mode: ViewMode,
    phase: Phase,
    head_on: bool,
    finger_on: bool,
    free_mouse: bool,
    mic_held: bool,
    shot_mode: bool, // When true: freezes current lens frame and allows Windows screenshots!
    status_toast: String,
    start: Instant,
    scale: f32,
    hover_x: f32,
    hover_y: f32,
    hits: HitAreas,
    lens: LensCache,
}

impl UiState {
    fn new(scale: f32) -> Self {
        Self {
            mode: ViewMode::Compact,
            phase: Phase::Idle,
            head_on: false,
            finger_on: true,
            free_mouse: true,
            mic_held: false,
            shot_mode: false,
            status_toast: "Free mouse ON".to_string(),
            start: Instant::now(),
            scale,
            hover_x: -1.0,
            hover_y: -1.0,
            hits: HitAreas::default(),
            lens: LensCache::new(),
        }
    }

    fn logical_size(&self) -> (f32, f32) {
        match self.mode {
            ViewMode::Float => (FLOAT_W, FLOAT_H),
            ViewMode::Compact => (COMPACT_W, COMPACT_H),
            ViewMode::Detail => {
                let extra = if self.phase == Phase::Confirm { CONFIRM_EXTRA_H } else { 0.0 };
                (DETAIL_W, DETAIL_H + extra)
            }
        }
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

fn fill_round(pix: &mut Pixmap, rect: Rect, r: f32, rgba: (u8, u8, u8, u8)) {
    if let Some(path) = rounded_rect_path(rect.x, rect.y, rect.w, rect.h, r) {
        let mut paint = Paint::default();
        paint.set_color_rgba8(rgba.0, rgba.1, rgba.2, rgba.3);
        paint.anti_alias = true;
        pix.fill_path(&path, &paint, FillRule::Winding, Transform::identity(), None);
    }
}

fn stroke_round(pix: &mut Pixmap, rect: Rect, r: f32, width: f32, rgba: (u8, u8, u8, u8)) {
    if let Some(path) = rounded_rect_path(rect.x, rect.y, rect.w, rect.h, r) {
        let mut paint = Paint::default();
        paint.set_color_rgba8(rgba.0, rgba.1, rgba.2, rgba.3);
        paint.anti_alias = true;
        let stroke = Stroke { width, ..Stroke::default() };
        pix.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
    }
}

fn draw_arc(pix: &mut Pixmap, cx: f32, cy: f32, r: f32, start_deg: f32, end_deg: f32, width: f32, rgba: (u8, u8, u8, u8)) {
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

fn draw_line(pix: &mut Pixmap, x0: f32, y0: f32, x1: f32, y1: f32, width: f32, rgba: (u8, u8, u8, u8)) {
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

fn draw_text(pix: &mut Pixmap, font: &Font, text: &str, x: f32, baseline_y: f32, size: f32, rgba: (u8, u8, u8, u8)) -> f32 {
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

/// Cute GLIDE manta glider with exact wing geometry and crisp eyes (ai/src/island/art.py).
fn draw_cute_glider(pix: &mut Pixmap, x: f32, y: f32, width: f32, t: f32, phase: &str, level: f32, docked: f32) {
    let sc = width / 144.0;
    let bob = width * 0.025 * (2.0 * t).sin();
    let thinking = if phase == "thinking" { 1.0 - docked } else { 0.0 };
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
    let eye_h = (13.0 + 2.0 * docked) * blink;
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
        let power = if phase == "speaking" { 0.9 } else { intensity };
        let mut h = 3.0 + (9.0 + 21.0 * power) * beat;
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
        fill_round(pix, Rect { x: x + fi * 4.5 * s, y: cy - hs * 0.5, w: 2.6 * s, h: hs }, 1.3 * s, col);
    }
}

/// Smooth alpha-blended bilinear liquid-glass shell (NO hard PNG-cutout edges!).
fn draw_liquid_shell(pix: &mut Pixmap, rect: Rect, radius: f32, lens_rgb: Option<(&[u8], usize, usize)>, s: f32) {
    // 1. Soft outer cast shadow (drawn cleanly first)
    for n in (1..=12).rev() {
        let nf = n as f32 * s * 1.15;
        let a = (4 + (12 - n) / 2) as u8;
        fill_round(
            pix,
            Rect {
                x: rect.x - nf * 0.9,
                y: rect.y + 4.0 * s - nf * 0.7,
                w: rect.w + nf * 1.8,
                h: rect.h + nf * 1.65,
            },
            radius + nf * 0.85,
            (5, 7, 9, a),
        );
    }

    // 2. Alpha-blend bilinearly upsampled refracted pixels over the shadow (silky anti-aliased edge!)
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
            let fy = ((py as f32 + 0.5 - rect.y) / rect.h * (lh as f32 - 1.0)).clamp(0.0, (lh - 1) as f32);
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
                    srgb[c] = top + (bot - top) * ty;
                }

                // Proper Porter-Duff SrcOver onto the existing soft shadow pixel!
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

    // 3. Adaptive frosted tint matching lens.py (keeps white text crisp over bright backgrounds!)
    let tint_a = if let Some((rgb, lw, lh)) = lens_rgb {
        let step = ((lw * lh) / 64).max(1);
        let (mut sum, mut cnt) = (0.0f32, 0.0f32);
        for i in (0..lw * lh).step_by(step) {
            let bi = i * 3;
            sum += 0.213 * rgb[bi] as f32 + 0.715 * rgb[bi + 1] as f32 + 0.072 * rgb[bi + 2] as f32;
            cnt += 1.0;
        }
        let avg = sum / cnt.max(1.0);
        // Dark desktop -> airy 82 alpha; bright white page -> clean readable 142 alpha
        (82.0 + (avg / 255.0) * 60.0).clamp(82.0, 148.0) as u8
    } else {
        195
    };
    fill_round(pix, rect, radius, (GLASS_TINT.0, GLASS_TINT.1, GLASS_TINT.2, tint_a));

    // 4. Exact triple inner bevel from ai/src/island/art.py
    for (inset, opacity, thick) in [(4.0f32, 10u8, 5.0f32), (1.6, 27, 1.0), (0.55, 114, 1.1)] {
        let ins = inset * s;
        stroke_round(
            pix,
            Rect { x: rect.x + ins, y: rect.y + ins, w: rect.w - ins * 2.0, h: rect.h - ins * 2.0 },
            (radius - ins).max(0.0),
            thick * s,
            (255, 255, 255, opacity),
        );
    }

    // 5. Opposing specular liquid-glass glints
    let glint = (255, 255, 255, 195);
    let len = (rect.w * 0.19).min((rect.w - radius * 2.0).max(0.0) * 0.5);
    let gw = 1.25 * s;
    draw_arc(pix, rect.x + radius, rect.y + radius, radius - 0.5 * s, 180.0, 249.0, gw, glint);
    draw_line(pix, rect.x + radius, rect.y + 0.5 * s, rect.x + radius + len, rect.y + 0.5 * s, gw, glint);
    draw_arc(pix, rect.x + rect.w - radius, rect.y + rect.h - radius, radius - 0.5 * s, 0.0, 62.0, gw, glint);
    draw_line(pix, rect.x + rect.w - radius, rect.y + rect.h - 0.5 * s, rect.x + rect.w - radius - len * 0.7, rect.y + rect.h - 0.5 * s, gw, glint);
}

fn draw_chip(pix: &mut Pixmap, rect: Rect, label: &str, on: bool, hovered: bool, s: f32) {
    let bg = if on {
        (LIVE.0, LIVE.1, LIVE.2, if hovered { 72 } else { 44 })
    } else {
        (255, 255, 255, if hovered { 34 } else { 16 })
    };
    let border = if on {
        (LIVE.0, LIVE.1, LIVE.2, 165)
    } else {
        (255, 255, 255, if hovered { 88 } else { 40 })
    };
    let r = rect.h * 0.5;
    fill_round(pix, rect, r, bg);
    stroke_round(pix, rect, r, 1.0 * s, border);

    let dot_r = 2.8 * s;
    fill_round(
        pix,
        Rect { x: rect.x + 10.0 * s, y: rect.y + rect.h * 0.5 - dot_r, w: dot_r * 2.0, h: dot_r * 2.0 },
        dot_r,
        if on { (LIVE.0, LIVE.1, LIVE.2, 255) } else { (MUTED.0, MUTED.1, MUTED.2, 95) },
    );
    let fs = 11.0 * s;
    draw_text(
        pix,
        font_bold(),
        label,
        rect.x + 21.0 * s,
        rect.y + rect.h * 0.5 + fs * 0.35,
        fs,
        if on { (INK.0, INK.1, INK.2, 250) } else { (MUTED.0, MUTED.1, MUTED.2, 195) },
    );
}

unsafe fn render_frame(hwnd: HWND, st: &mut UiState) -> (Pixmap, i32, i32) {
    let s = st.scale;
    let t = st.start.elapsed().as_secs_f32();
    let (lw, lh) = st.logical_size();
    let cw = ((lw + PAD_X * 2.0) * s).ceil() as i32;
    let ch = ((lh + PAD_TOP + PAD_BOT) * s).ceil() as i32;

    let screen_w = GetSystemMetrics(SM_CXSCREEN);
    let win_x = (screen_w - cw) / 2;
    let win_y = 10;

    let mut pix = Pixmap::new(cw as u32, ch as u32).expect("pixmap");
    st.hits = HitAreas::default();

    // --- Mode 1: Cute floating GLIDE manta glider only ---
    if st.mode == ViewMode::Float {
        let level = if matches!(st.phase, Phase::Listening | Phase::Speaking) || st.mic_held {
            0.55 + 0.35 * (t * 6.0).sin().abs()
        } else {
            0.0
        };
        let cx = cw as f32 * 0.5;
        let cy = ch as f32 * 0.5 - 4.0 * s;
        draw_cute_glider(&mut pix, cx, cy, 98.0 * s, t, st.phase.art_phase(), level, 1.0);
        let dot_a = if matches!(st.phase, Phase::Listening | Phase::Speaking) { 245 } else { 185 };
        for i in -2i32..=2 {
            let wave = 0.5 + 0.5 * (10.0 * t - i as f32 * 1.1).sin();
            let h = (2.2 + (1.0 - (i.abs() as f32) / 3.5) * 4.5 * wave) * s;
            let dx = cx + i as f32 * 5.0 * s;
            let dy = ch as f32 - 14.0 * s;
            fill_round(&mut pix, Rect { x: dx - 1.3 * s, y: dy - h * 0.5, w: 2.6 * s, h }, 1.3 * s, (LIVE.0, LIVE.1, LIVE.2, dot_a));
        }
        st.hits.cycle_mode = Some(Rect { x: 0.0, y: 0.0, w: cw as f32, h: ch as f32 });
        return (pix, win_x, win_y);
    }

    // --- Modes 2 & 3: Identical cohesive Liquid-Glass pill ---
    let pill = Rect { x: PAD_X * s, y: PAD_TOP * s, w: lw * s, h: lh * s };
    let radius = (26.0 * s).min(pill.h * 0.5);

    // Freeze live sampling in Shot mode so screenshots show the exact glass frame!
    if !st.shot_mode {
        let region = (
            win_x + pill.x.round() as i32,
            win_y + pill.y.round() as i32,
            pill.w.round() as i32,
            pill.h.round() as i32,
        );
        let need_resample = st.lens.last_region != region
            || st.lens.last_sample.is_none_or(|ts| ts.elapsed().as_millis() >= 25);
        if need_resample {
            let lw_i = (lw.round() as i32).max(8);
            let lh_i = (lh.round() as i32).max(8);
            if let Some(bgra) = sample_desktop_bgra(hwnd, region.0, region.1, region.2, region.3) {
                let mut small = vec![0u8; (lw_i * lh_i * 4) as usize];
                let rw = region.2 as usize;
                let rh = region.3 as usize;
                for y in 0..lh_i as usize {
                    let sy = (y * rh / lh_i as usize).min(rh - 1);
                    for x in 0..lw_i as usize {
                        let sx = (x * rw / lw_i as usize).min(rw - 1);
                        let src = (sy * rw + sx) * 4;
                        let dst = (y * lw_i as usize + x) * 4;
                        small[dst..dst + 4].copy_from_slice(&bgra[src..src + 4]);
                    }
                }
                let frame = render_liquid_glass(&small, lw_i as usize, lh_i as usize, radius / s, &mut st.lens);
                // Smooth exponential cross-fade so window switches & scrolls glide instead of popping!
                if st.lens.last_region == region && st.lens.last_frame.len() == frame.len() {
                    for (dst, src) in st.lens.last_frame.iter_mut().zip(frame.iter()) {
                        let d = *dst as f32;
                        let n = *src as f32;
                        *dst = (d + (n - d) * 0.32).round().clamp(0.0, 255.0) as u8;
                    }
                } else {
                    st.lens.last_frame = frame;
                }
                st.lens.last_region = region;
                st.lens.last_sample = Some(Instant::now());
            }
        }
    }

    let lens_view = if !st.lens.last_frame.is_empty() && st.lens.w > 0 && st.lens.h > 0 {
        Some((st.lens.last_frame.as_slice(), st.lens.w, st.lens.h))
    } else {
        None
    };

    draw_liquid_shell(&mut pix, pill, radius, lens_view, s);

    // Same cute glider header across Compact AND Detail
    let hdr_h = COMPACT_H * s;
    let hdr_cy = pill.y + hdr_h * 0.5;
    let level = if matches!(st.phase, Phase::Listening | Phase::Speaking) || st.mic_held { 0.65 } else { 0.0 };
    draw_cute_glider(&mut pix, pill.x + 32.0 * s, hdr_cy, 44.0 * s, t, st.phase.art_phase(), level, 0.0);

    draw_text(&mut pix, font_bold(), "GLIDE", pill.x + 62.0 * s, hdr_cy + 4.5 * s, 13.0 * s, (INK.0, INK.1, INK.2, 250));
    draw_text(&mut pix, font_reg(), st.phase.label(), pill.x + 112.0 * s, hdr_cy + 4.2 * s, 12.0 * s, (MUTED.0, MUTED.1, MUTED.2, 220));

    let stop_rect = Rect { x: pill.x + pill.w - 36.0 * s, y: hdr_cy - 11.0 * s, w: 22.0 * s, h: 22.0 * s };
    let stop_hov = stop_rect.contains(st.hover_x, st.hover_y);
    fill_round(&mut pix, stop_rect, 11.0 * s, if stop_hov { (242, 139, 130, 110) } else { (255, 255, 255, 24) });
    fill_round(&mut pix, Rect { x: stop_rect.x + 7.5 * s, y: stop_rect.y + 7.5 * s, w: 7.0 * s, h: 7.0 * s }, 1.6 * s, (INK.0, INK.1, INK.2, 240));
    st.hits.stop_btn = Some(stop_rect);

    draw_waveform(&mut pix, stop_rect.x - 58.0 * s, hdr_cy, t, level, st.phase.art_phase(), s);

    if st.mode == ViewMode::Detail {
        let fb = Rect { x: stop_rect.x - 154.0 * s, y: hdr_cy - 10.0 * s, w: 44.0 * s, h: 20.0 * s };
        fill_round(&mut pix, fb, 10.0 * s, (255, 255, 255, if fb.contains(st.hover_x, st.hover_y) { 46 } else { 18 }));
        let fl = "Float";
        draw_text(&mut pix, font_reg(), fl, fb.x + (fb.w - text_width(font_reg(), fl, 10.0 * s)) * 0.5, hdr_cy + 3.4 * s, 10.0 * s, (INK.0, INK.1, INK.2, 230));
        st.hits.float_btn = Some(fb);

        let sb = Rect { x: fb.x + fb.w + 6.0 * s, y: hdr_cy - 10.0 * s, w: 42.0 * s, h: 20.0 * s };
        fill_round(&mut pix, sb, 10.0 * s, if st.shot_mode { (LIVE.0, LIVE.1, LIVE.2, 66) } else { (255, 255, 255, if sb.contains(st.hover_x, st.hover_y) { 46 } else { 18 }) });
        let sl = if st.shot_mode { "Live" } else { "Shot" };
        draw_text(&mut pix, font_reg(), sl, sb.x + (sb.w - text_width(font_reg(), sl, 10.0 * s)) * 0.5, hdr_cy + 3.4 * s, 10.0 * s, (INK.0, INK.1, INK.2, 230));
        st.hits.shot_btn = Some(sb);
    }

    st.hits.cycle_mode = Some(Rect { x: pill.x, y: pill.y, w: pill.w - 170.0 * s, h: hdr_h });

    // Clean, matching glass Detail body (no heavy opaque card or debug strip!)
    if st.mode == ViewMode::Detail {
        fill_round(&mut pix, Rect { x: pill.x + 18.0 * s, y: pill.y + hdr_h, w: pill.w - 36.0 * s, h: 1.0 * s }, 0.5, (255, 255, 255, 28));

        let text_y = pill.y + hdr_h + 26.0 * s;
        draw_text(&mut pix, font_bold(), st.phase.detail(), pill.x + 20.0 * s, text_y, 12.6 * s, (INK.0, INK.1, INK.2, 250));
        draw_text(&mut pix, font_reg(), &st.status_toast, pill.x + 20.0 * s, text_y + 18.0 * s, 10.6 * s, (MUTED.0, MUTED.1, MUTED.2, 185));

        let mut chips_y = pill.y + hdr_h + 58.0 * s;
        if st.phase == Phase::Confirm {
            let bw = (pill.w - 40.0 * s - 10.0 * s) * 0.5;
            let bh = 30.0 * s;
            let approve = Rect { x: pill.x + 20.0 * s, y: chips_y, w: bw, h: bh };
            let deny = Rect { x: approve.x + bw + 10.0 * s, y: chips_y, w: bw, h: bh };
            fill_round(&mut pix, approve, 10.0 * s, (LIVE.0, LIVE.1, LIVE.2, if approve.contains(st.hover_x, st.hover_y) { 80 } else { 48 }));
            stroke_round(&mut pix, approve, 10.0 * s, 1.0 * s, (LIVE.0, LIVE.1, LIVE.2, 180));
            let al = "Approve & Send";
            draw_text(&mut pix, font_bold(), al, approve.x + (approve.w - text_width(font_bold(), al, 11.2 * s)) * 0.5, approve.y + approve.h * 0.5 + 4.0 * s, 11.2 * s, (INK.0, INK.1, INK.2, 250));
            fill_round(&mut pix, deny, 10.0 * s, (242, 139, 130, if deny.contains(st.hover_x, st.hover_y) { 75 } else { 40 }));
            stroke_round(&mut pix, deny, 10.0 * s, 1.0 * s, (242, 139, 130, 165));
            let dl = "Keep as Draft";
            draw_text(&mut pix, font_bold(), dl, deny.x + (deny.w - text_width(font_bold(), dl, 11.2 * s)) * 0.5, deny.y + deny.h * 0.5 + 4.0 * s, 11.2 * s, (INK.0, INK.1, INK.2, 250));
            st.hits.approve_btn = Some(approve);
            st.hits.deny_btn = Some(deny);
            chips_y += bh + 12.0 * s;
        }

        let gap = 8.0 * s;
        let ch_chip = 28.0 * s;
        let cw_chip = (pill.w - 40.0 * s - gap * 3.0) / 4.0;
        let head = Rect { x: pill.x + 20.0 * s, y: chips_y, w: cw_chip, h: ch_chip };
        let finger = Rect { x: head.x + (cw_chip + gap), y: chips_y, w: cw_chip, h: ch_chip };
        let mouse = Rect { x: head.x + (cw_chip + gap) * 2.0, y: chips_y, w: cw_chip, h: ch_chip };
        let mic = Rect { x: head.x + (cw_chip + gap) * 3.0, y: chips_y, w: cw_chip, h: ch_chip };

        draw_chip(&mut pix, head, "Head", st.head_on, head.contains(st.hover_x, st.hover_y), s);
        draw_chip(&mut pix, finger, "Finger", st.finger_on, finger.contains(st.hover_x, st.hover_y), s);
        draw_chip(&mut pix, mouse, "Mouse", st.free_mouse, mouse.contains(st.hover_x, st.hover_y), s);
        draw_chip(&mut pix, mic, "Hold Mic", st.mic_held, mic.contains(st.hover_x, st.hover_y), s);
        st.hits.head_chip = Some(head);
        st.hits.finger_chip = Some(finger);
        st.hits.mouse_chip = Some(mouse);
        st.hits.mic_chip = Some(mic);

        let hint = "Keys 1–7 preview states · Click Shot to allow screenshots";
        let hw_t = text_width(font_reg(), hint, 9.5 * s);
        draw_text(&mut pix, font_reg(), hint, pill.x + (pill.w - hw_t) * 0.5, chips_y + ch_chip + 16.0 * s, 9.5 * s, (MUTED.0, MUTED.1, MUTED.2, 135));
    }

    (pix, win_x, win_y)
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

unsafe fn capture_lens_now(hwnd: HWND, st: &mut UiState) {
    let s = st.scale;
    let (lw, lh) = st.logical_size();
    let cw = ((lw + PAD_X * 2.0) * s).ceil() as i32;
    let screen_w = GetSystemMetrics(SM_CXSCREEN);
    let win_x = (screen_w - cw) / 2;
    let win_y = 10;
    let pill_x = win_x + (PAD_X * s).round() as i32;
    let pill_y = win_y + (PAD_TOP * s).round() as i32;
    let pill_w = (lw * s).round() as i32;
    let pill_h = (lh * s).round() as i32;
    let radius = (26.0 * s).min(pill_h as f32 * 0.5);
    let lw_i = (lw.round() as i32).max(8);
    let lh_i = (lh.round() as i32).max(8);
    if let Some(bgra) = sample_desktop_bgra(hwnd, pill_x, pill_y, pill_w, pill_h) {
        let mut small = vec![0u8; (lw_i * lh_i * 4) as usize];
        let rw = pill_w as usize;
        let rh = pill_h as usize;
        for y in 0..lh_i as usize {
            let sy = (y * rh / lh_i as usize).min(rh - 1);
            for x in 0..lw_i as usize {
                let sx = (x * rw / lw_i as usize).min(rw - 1);
                let src = (sy * rw + sx) * 4;
                let dst = (y * lw_i as usize + x) * 4;
                small[dst..dst + 4].copy_from_slice(&bgra[src..src + 4]);
            }
        }
        let frame = render_liquid_glass(&small, lw_i as usize, lh_i as usize, radius / s, &mut st.lens);
        st.lens.last_frame = frame;
        st.lens.last_region = (pill_x, pill_y, pill_w, pill_h);
        st.lens.last_sample = Some(Instant::now());
    }
}

unsafe fn set_shot_mode(hwnd: HWND, st: &mut UiState, enabled: bool) {
    if enabled {
        // Grab ONE fresh frame right behind the pill while capture-exclusion is STILL ON,
        // so the frozen glass matches the exact current wallpaper/window!
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        capture_lens_now(hwnd, st);
        st.shot_mode = true;
        let _ = SetWindowDisplayAffinity(hwnd, WDA_NONE);
        st.status_toast = "Snapshot frozen — Snipping Tool ready!".to_string();
    } else {
        st.shot_mode = false;
        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        st.lens.last_sample = None;
        st.status_toast = "Live liquid glass ON".to_string();
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER => {
            if wparam.0 == TIMER_ANIM_ID {
                if let Some(lock) = STATE.get() {
                    let mut st = lock.lock().unwrap();
                    let (pix, x, y) = render_frame(hwnd, &mut st);
                    drop(st);
                    present(hwnd, &pix, x, y);
                }
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            if let Some(lock) = STATE.get() {
                let mut st = lock.lock().unwrap();
                st.hover_x = x;
                st.hover_y = y;
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            if let Some(lock) = STATE.get() {
                let mut st = lock.lock().unwrap();
                if st.hits.stop_btn.is_some_and(|r| r.contains(x, y)) {
                    st.phase = Phase::Idle;
                    st.mic_held = false;
                    st.status_toast = "Stopped (Esc)".to_string();
                } else if st.hits.float_btn.is_some_and(|r| r.contains(x, y)) {
                    st.mode = ViewMode::Float;
                    st.lens.last_sample = None;
                } else if st.hits.shot_btn.is_some_and(|r| r.contains(x, y)) {
                    let next = !st.shot_mode;
                    set_shot_mode(hwnd, &mut st, next);
                } else if st.hits.approve_btn.is_some_and(|r| r.contains(x, y)) {
                    st.phase = Phase::Acting;
                    st.status_toast = "Approved → sending".to_string();
                } else if st.hits.deny_btn.is_some_and(|r| r.contains(x, y)) {
                    st.phase = Phase::Idle;
                    st.status_toast = "Denied → kept as draft".to_string();
                } else if st.hits.head_chip.is_some_and(|r| r.contains(x, y)) {
                    st.head_on = !st.head_on;
                    st.status_toast = format!("Head tracking {}", if st.head_on { "ON" } else { "OFF" });
                } else if st.hits.finger_chip.is_some_and(|r| r.contains(x, y)) {
                    st.finger_on = !st.finger_on;
                    st.status_toast = format!("Finger tracking {}", if st.finger_on { "ON" } else { "OFF" });
                } else if st.hits.mouse_chip.is_some_and(|r| r.contains(x, y)) {
                    st.free_mouse = !st.free_mouse;
                    st.status_toast = format!("Free mouse {}", if st.free_mouse { "ON" } else { "OFF" });
                } else if st.hits.mic_chip.is_some_and(|r| r.contains(x, y)) {
                    st.mic_held = !st.mic_held;
                    st.phase = if st.mic_held { Phase::Listening } else { Phase::Idle };
                    st.status_toast = if st.mic_held { "Listening..." } else { "Mic released" }.to_string();
                } else if st.hits.cycle_mode.is_some_and(|r| r.contains(x, y)) {
                    st.mode = match st.mode {
                        ViewMode::Float => ViewMode::Compact,
                        ViewMode::Compact => ViewMode::Detail,
                        ViewMode::Detail => ViewMode::Compact,
                    };
                    if !st.shot_mode {
                        st.lens.last_sample = None;
                    }
                    st.status_toast = format!("Free mouse {}", if st.free_mouse { "ON" } else { "OFF" });
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u32;
            if let Some(p) = Phase::from_key(vk) {
                if let Some(lock) = STATE.get() {
                    let mut st = lock.lock().unwrap();
                    st.phase = p;
                    st.mic_held = p == Phase::Listening;
                }
            } else if vk == 0x51 || vk == 0x1B {
                PostQuitMessage(0);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(hwnd, TIMER_ANIM_ID);
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn main() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let scale = (GetDpiForSystem() as f32 / 96.0).max(1.0);
        let _ = STATE.set(Mutex::new(UiState::new(scale)));

        let hinst = GetModuleHandleW(None).unwrap();
        let class_name = wide("GLIDEFloatingUiPreview");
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
            PCWSTR(wide("GLIDE UI Preview").as_ptr()),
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

        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetTimer(hwnd, TIMER_ANIM_ID, 16, None);

        println!("[glide-ui-preview] Polished GLIDE Floating Liquid-Glass UI running!");
        println!("  • Click header/glider: Float ↔ Compact ↔ Detail (same glass material everywhere)");
        println!("  • Click 'Shot' in Detail mode to freeze glass & allow Windows screenshots!");
        println!("  • Right-click the pill (or Ctrl+C here) to quit");

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
