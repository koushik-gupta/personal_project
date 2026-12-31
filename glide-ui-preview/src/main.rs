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
    GetCursorPos, WM_RBUTTONUP, WM_TIMER, WNDCLASSW, WS_EX_LAYERED, WM_KEYUP, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_KILLFOCUS,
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

const WIDTH: f32 = 428.0;
const HEADER: f32 = 68.0;
const FULL: f32 = 284.0;
const TIMER_ANIM_ID: usize = 1;

static FONT_REG: OnceLock<Font> = OnceLock::new();
static FONT_BOLD: OnceLock<Font> = OnceLock::new();
static STATE: OnceLock<Mutex<UiState>> = OnceLock::new();

fn font_reg() -> &'static Font {
    FONT_REG.get_or_init(|| {
        let bytes = include_bytes!("../fonts/Inter-Regular.ttf");
        Font::from_bytes(bytes.as_slice(), FontSettings::default()).expect("Inter-Regular.ttf")
    })
}

fn font_bold() -> &'static Font {
    FONT_BOLD.get_or_init(|| {
        let bytes = include_bytes!("../fonts/Inter-SemiBold.ttf");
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
    edge_btn: Option<Rect>,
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
    bottom: bool,
    height: f32,
    tick: Instant,
    since: Instant,
    shot_started: Instant,
    notice: &'static str,
    held_key: bool,
    animation: [f32; 4],
    start: Instant,
    scale: f32,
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
            bottom: false,
            height: HEADER,
            tick: Instant::now(),
            since: Instant::now(),
            shot_started: Instant::now(),
            notice: "",
            held_key: false,
            animation: [0.,1.,1.,0.],
            start: Instant::now(),
            scale,
            hits: HitAreas::default(),
            lens: LensCache::new(),
        }
    }

    fn enter(&mut self, phase: Phase, notice: &'static str) {
        self.since = Instant::now();
        self.phase = phase;
        self.mic_held = phase == Phase::Listening;
        self.held_key = false;
        self.notice = notice;
        if matches!(phase, Phase::Confirm | Phase::Error) {
            self.mode = ViewMode::Detail;
        }
    }

    fn expand(&mut self) {
        self.mode = if self.mode == ViewMode::Compact { ViewMode::Detail } else { ViewMode::Compact };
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
        "listening" => 18.0, "proposal" => 19.0, "error" => 8.0, _ => 15.0,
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
        let power = intensity;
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
fn draw_liquid_shell(pix: &mut Pixmap, rect: Rect, radius: f32, lens_rgb: Option<(&[u8], usize, usize)>, s: f32, bottom: bool) {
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
            let fy = ((py as f32 + 0.5 - rect.y + if bottom { FULL*s-rect.h } else { 0. }) / (FULL*s) * (lh as f32 - 1.0)).clamp(0.0, (lh - 1) as f32);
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
                    let gleam = 42.0 * (1.0-v).powi(4) * (1.0-u)
                        + 31.0 * v.powi(5) * u + 52.0 * (1.0 + dist / (6.0*s)).max(0.0).powi(2);
                    srgb[c] = (sample + gleam).min(255.0);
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
        (132.0 + 60.0 * avg / 255.0) as u8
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

type Color = (u8,u8,u8,u8);
const WHITE: Color = (INK.0, INK.1, INK.2, 255);
const MIST: Color = (MUTED.0, MUTED.1, MUTED.2, 206);
const MINT: Color = (LIVE.0, LIVE.1, LIVE.2, 255);
const DARK: Color = (9, 28, 29, 255);

fn stream(line: &str, elapsed: f32) -> String {
    line.chars().take(1 + (elapsed * 21.) as usize).collect()
}

unsafe fn render_frame(hwnd: HWND, st: &mut UiState) -> (Pixmap, i32, i32) {
    let dpi = windows::Win32::UI::HiDpi::GetDpiForWindow(hwnd);
    if dpi > 0 { st.scale = dpi as f32 / 96.; }
    let s = st.scale;
    let dt = st.tick.elapsed().as_secs_f32().min(0.05);
    st.tick = Instant::now();
    let t = st.start.elapsed().as_secs_f32();
    let age = st.since.elapsed().as_secs_f32();
    let target = if st.mode == ViewMode::Detail { FULL } else { HEADER };
    st.height += (target - st.height) * (1. - (-19.*dt).exp());
    if (st.height-target).abs() < 0.4 { st.height = target; }
    let h = st.height;
    let width = ((WIDTH + PAD_X*2.)*s).ceil() as i32;
    let height = ((h + PAD_TOP + PAD_BOT)*s).ceil() as i32;
    let mut work = windows::Win32::Foundation::RECT::default();
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS};
    if SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(std::ptr::addr_of_mut!(work).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0)).is_err() {
        work.right = GetSystemMetrics(SM_CXSCREEN);
        work.bottom = GetSystemMetrics(windows::Win32::UI::WindowsAndMessaging::SM_CYSCREEN);
    }
    let x = (work.left+work.right-width)/2;
    let y = if st.bottom { work.bottom-height } else { work.top+(10.*s) as i32 };
    if st.shot_mode && st.shot_started.elapsed().as_secs() >= 45 {
        set_shot_mode(hwnd, st, false);
    }

    // Keep optical coordinates anchored to the desktop as the glass opens.
    let left = x + (PAD_X*s).round() as i32;
    let top = y + (PAD_TOP*s).round() as i32 - if st.bottom { ((FULL-h)*s).round() as i32 } else { 0 };
    let w = (WIDTH*s).round() as i32;
    let full = (FULL*s).round() as i32;
    let lens = &mut st.lens;
    if !st.shot_mode && lens.last_sample.map_or(true, |i| i.elapsed().as_millis() >= 48) {
        lens.last_sample = Some(Instant::now());
        if let Some(raw) = sample_desktop_bgra(hwnd,left,top,w,full) {
            let (lw,lh) = (WIDTH as usize / 2,FULL as usize / 2);
            let mut small = Vec::with_capacity(lw*lh*4);
            for j in 0..lh {
                for i in 0..lw {
                    let p = (((2*j+1)*full as usize/(2*lh))*w as usize + (2*i+1)*w as usize/(2*lw))*4;
                    small.extend_from_slice(&raw[p..p+4]);
                }
            }
            if small != lens.previous {
                let processed = render_liquid_glass(&small,lw,lh,16.,lens);
                lens.target = processed;
                lens.previous = small;
                if lens.last_frame.is_empty() { lens.last_frame.clone_from(&lens.target); }
            }
        }
    }
    let mix = 1. - (-15.*dt).exp();
    for (a,b) in lens.last_frame.iter_mut().zip(&lens.target) {
        let gap = *b as f32 - *a as f32;
        *a = (*a as f32 + gap.signum() * (gap.abs()*mix).ceil()) as u8;
    }
    let glass = (!lens.last_frame.is_empty()).then_some((lens.last_frame.as_slice(),lens.w,lens.h));
    let mut canvas = Pixmap::new(width as u32,height as u32).unwrap();
    let p = &mut canvas;
    let xx = |u:f32| (PAD_X+u)*s;
    let yy = |v:f32| (PAD_TOP+v)*s;
    let rect = |u,v,w:f32,h:f32| Rect { x:xx(u),y:yy(v),w:w*s,h:h*s };
    let mut cursor = POINT::default();
    let _ = GetCursorPos(&mut cursor);
    let (mx,my) = ((cursor.x-x) as f32,(cursor.y-y) as f32);
    let over = |r:Rect| r.contains(mx,my);
    let label = |p:&mut Pixmap,txt:&str,u,v,size:f32,bold:bool,c| {
        draw_text(p,if bold {font_bold()} else {font_reg()},txt,xx(u),yy(v),size*s,c);
    };
    let center = |p:&mut Pixmap,txt:&str,u:f32,v,size:f32,c| {
        label(p,txt,u-text_width(font_bold(),txt,size*s)/(2.*s),v,size,true,c);
    };
    let line = |p:&mut Pixmap,u,v,a,b,width:f32,c| draw_line(p,xx(u),yy(v),xx(a),yy(b),width*s,c);
    let phase = st.phase;
    let accent = match phase {
        Phase::Error => (255,178,164,255),
        Phase::Confirm => (255,223,167,255),
        _ => MINT,
    };
    let level = if matches!(phase,Phase::Listening|Phase::Speaking) {
        (0.56 + 0.28*(age*8.).sin()+0.16*(age*17.).cos()).clamp(0.,1.)
    } else { 0. };
    draw_liquid_shell(p,rect(0.,0.,WIDTH,h),34.*s,glass,s,st.bottom);
    let mut hits = HitAreas::default();
    hits.cycle_mode = Some(rect(0.,0.,WIDTH,HEADER));
    draw_cute_glider(p,xx(43.),yy(34.),54.*s,t,phase.art_phase(),level,0.85);
    label(p,"GLIDE",82.,29.,14.,true,WHITE);
    fill_round(p,rect(136.,21.,6.,6.),3.*s,accent);
    label(p,phase.label(),149.,29.,13.,true,accent);
    let subtitle = match phase {
        Phase::Idle if age < 2. && !st.notice.is_empty() => st.notice.to_string(),
        Phase::Idle => "Hold Alt+Shift+Space to talk".into(),
        Phase::Listening => stream("Draft a note to Maya…",age),
        Phase::Thinking => format!("Reviewing notes  ·  {}:{:02}",age as u64/60,age as u64%60),
        Phase::Acting => "Composing a draft  ·  Mail".into(),
        Phase::Speaking => "Reading your draft".into(),
        Phase::Confirm => "Send email to Maya Chen?".into(),
        Phase::Error => "Connection interrupted".into(),
    };
    let subtitle = if over(rect(324.,16.,36.,36.)) {"Stop  ·  Esc"} else {subtitle.as_str()};
    label(p,subtitle,82.,49.,12.,false,MIST);
    draw_waveform(p,xx(259.),yy(34.),t,level,phase.art_phase(),s);
    let stop = rect(324.,16.,36.,36.);
    hits.stop_btn = Some(stop);
    fill_round(p,stop,18.*s,(255,255,255,if over(stop){54}else{21}));
    fill_round(p,rect(336.,28.,12.,12.),3.*s,WHITE);
    let arrow = if st.mode == ViewMode::Compact { 3. } else { -3. };
    if over(rect(371.,14.,40.,40.)) { fill_round(p,rect(371.,14.,40.,40.),20.*s,(255,255,255,24)); }
    for dx in [-6.,6.] { line(p,391.+dx,34.-arrow,391.,34.+arrow,1.8,WHITE); }

    // Reveal content on one transparent layer, clipped inside the animated shell.
    if h > HEADER+1. {
        let mut layer = Pixmap::new(width as u32,((h+PAD_TOP-10.)*s).ceil() as u32).unwrap();
        let q = &mut layer;
        let ready = h > FULL-4. && st.mode == ViewMode::Detail;
        let rule = (255,255,255,35);
        line(q,23.,68.,405.,68.,0.9,rule);
        let (section,first,second) = match phase {
            Phase::Idle => ("VOICE INPUT","What would you like to do?","Hold the shortcut or tap the mic below."),
            Phase::Listening => ("LIVE TRANSCRIPT","Draft a note to Maya about moving","our design review to Friday afternoon."),
            Phase::Thinking => ("PREPARING DRAFT","Checking the meeting details…","Matching the recipient and the new time."),
            Phase::Acting => ("MAIL   /   CREATE DRAFT","Writing to Maya Chen","Design review  ·  Friday afternoon"),
            Phase::Speaking => ("REPLY","I drafted a note asking Maya to move","the review to Friday. It hasn’t been sent."),
            Phase::Confirm => ("SEND EMAIL   /   MAYA CHEN","Can we move our design review to Friday?",""),
            Phase::Error => ("CONNECTION","I couldn’t reach the mail service.",""),
        };
        label(q,section,24.,94.,10.5,true,accent);
        let live = matches!(phase,Phase::Listening|Phase::Speaking);
        let one = if live {stream(first,age)} else {first.into()};
        let two = if live && age*21. < first.chars().count() as f32 {String::new()}
            else if live {stream(second,age-first.chars().count() as f32/21.)} else {second.into()};
        label(q,&one,24.,120.,16.,true,WHITE);
        label(q,&two,24.,143.,14.,false,MIST);
        if matches!(phase,Phase::Confirm|Phase::Error) {
            for (i,caption) in ["Keep as Draft",if phase==Phase::Error {"Retry"} else {"Approve send"}].iter().enumerate() {
                let u = 24.+i as f32*194.;
                let r = rect(u,133.,186.,33.);
                let primary = i==1;
                fill_round(q,r,16.5*s,if primary {if over(r){WHITE}else{MINT}}else{(255,255,255,if over(r){48}else{23})});
                center(q,caption,u+93.,154.,12.,if primary {DARK}else{WHITE});
                if ready { if primary { hits.approve_btn=Some(r); } else { hits.deny_btn=Some(r); } }
            }
        }
        line(q,23.,178.,405.,178.,0.9,rule);
        let states = [st.head_on,st.finger_on,st.free_mouse,st.mic_held];
        for (i,name) in ["Head tracking","Finger tracking","Free mouse","Mic"].iter().enumerate() {
            let u = 67.+98.*i as f32;
            let r = rect(u-48.,182.,96.,62.);
            let on = states[i];
            let k = &mut st.animation[i];
            *k += ((on as u8 as f32)-*k)*mix;
            if over(r) { fill_round(q,r,15.*s,(255,255,255,13)); }
            fill_round(q,rect(u-17.,193.,34.,19.),9.5*s,if on {MINT}else{(255,255,255,43)});
            fill_round(q,rect(u-14.+15.* *k,196.,13.,13.),6.5*s,if on {DARK}else{WHITE});
            center(q,name,u,232.,11.,if on {WHITE}else{MIST});
            if ready {
                match i {0=>hits.head_chip=Some(r),1=>hits.finger_chip=Some(r),2=>hits.mouse_chip=Some(r),_=>hits.mic_chip=Some(r)}
            }
        }
        let edge = rect(18.,246.,113.,31.);
        let shot = rect(249.,246.,159.,31.);
        if ready {hits.edge_btn=Some(edge); hits.shot_btn=Some(shot);}
        label(q,if st.bottom {"Dock at top"}else{"Dock at bottom"},25.,264.,11.,false,if over(edge){WHITE}else{MIST});
        center(q,"Esc to stop",214.,264.,11.,MIST);
        let capture = if st.shot_mode {format!("Capture on · {}s",45u64.saturating_sub(st.shot_started.elapsed().as_secs()))}else{"Allow screenshots".into()};
        let offset = text_width(font_reg(),&capture,11.*s)/s;
        label(q,&capture,402.-offset,264.,11.,false,if st.shot_mode {MINT}else if over(shot){WHITE}else{MIST});
        let mut paint = tiny_skia::PixmapPaint::default();
        paint.opacity = ((h-HEADER)/(FULL-HEADER)).powi(2);
        p.draw_pixmap(0,0,layer.as_ref(),&paint,Transform::identity(),None);
    }
    st.hits = hits;
    (canvas,x,y)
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
    } else {
        eprintln!("Windows could not change screenshot protection.");
        st.shot_started = Instant::now();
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
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as f32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
            if let Some(lock) = STATE.get() {
                let mut st = lock.lock().unwrap();
                let hit = |area:Option<Rect>| area.is_some_and(|r|r.contains(x,y));
                let b = &st.hits;
                if hit(b.stop_btn) {
                    st.enter(Phase::Idle,"Stopped");
                } else if hit(b.shot_btn) {
                    let enabled = !st.shot_mode;
                    set_shot_mode(hwnd,&mut st,enabled);
                } else if hit(b.edge_btn) {
                    st.bottom = !st.bottom;
                    st.lens.last_sample = None;
                } else if hit(b.head_chip) {
                    st.head_on = !st.head_on;
                } else if hit(b.finger_chip) {
                    st.finger_on = !st.finger_on;
                } else if hit(b.mouse_chip) {
                    st.free_mouse = !st.free_mouse;
                } else if hit(b.mic_chip) {
                    let phase = if st.mic_held {Phase::Idle} else {Phase::Listening};
                    st.enter(phase,"");
                } else if hit(b.approve_btn) {
                    if st.phase == Phase::Error {
                        st.enter(Phase::Thinking,"");
                    } else if st.phase == Phase::Confirm {
                        st.enter(Phase::Idle,"Send approved · Preview only");
                    }
                } else if hit(b.deny_btn) {
                    st.enter(Phase::Idle,"Kept as draft");
                } else if hit(b.cycle_mode) {
                    st.expand();
                }
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            // Step through sample turns without a visible preview toolbar.
            if let Some(lock) = STATE.get() {
                let mut st = lock.lock().unwrap();
                let next = Phase::from_key(0x31+(st.phase as u32+1)%7).unwrap();
                st.enter(next,"");
            }
            LRESULT(0)
        }
        WM_SYSKEYDOWN | WM_KEYDOWN => {
            use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState,VK_MENU,VK_SHIFT};
            let vk = wparam.0 as u32;
            let talking = vk == 0x20 && GetKeyState(VK_MENU.0 as i32) < 0 && GetKeyState(VK_SHIFT.0 as i32) < 0;
            if msg == WM_SYSKEYDOWN && !talking {
                return DefWindowProcW(hwnd,msg,wparam,lparam);
            }
            if lparam.0 & (1<<30) != 0 { return LRESULT(0); }
            if let Some(lock) = STATE.get() {
                let mut st = lock.lock().unwrap();
                if talking {
                    st.enter(Phase::Listening,"");
                    st.held_key = true;
                } else if let Some(phase) = Phase::from_key(vk) {
                    st.enter(phase,"");
                } else {
                    match vk {
                        0x1B => st.enter(Phase::Idle,"Stopped"),
                        0x0D => st.expand(),
                        0x42 => st.bottom = !st.bottom,
                        0x53 => {
                            let enabled = !st.shot_mode;
                            set_shot_mode(hwnd,&mut st,enabled);
                        }
                        0x51 => PostQuitMessage(0),
                        _ => {}
                    }
                }
            }
            LRESULT(0)
        }
        WM_KEYUP | WM_SYSKEYUP | WM_KILLFOCUS => {
            if let Some(lock) = STATE.get() {
                let mut st = lock.lock().unwrap();
                if st.held_key && (msg == WM_KILLFOCUS || matches!(wparam.0,0x20|0x10|0x12)) {
                    st.enter(Phase::Idle,"Mic released");
                    return LRESULT(0);
                }
            }
            DefWindowProcW(hwnd,msg,wparam,lparam)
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
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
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

        println!("GLIDE preview · Click header to expand · Right-click or 1–7 to preview states");
        println!("Esc stops · B docks · S allows screenshots for 45s · Q quits");

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
