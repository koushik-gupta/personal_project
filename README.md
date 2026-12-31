# GLIDE Desktop Assistant

Native Rust desktop automation engine paired with a standalone floating liquid-glass UI preview.

- **`engine/`** — Streamlined Rust runtime pre-tuned for free-mouse control (`pointer_independent_mode = false`), streaming execution, and Win32 hold-to-talk (`Alt+Shift+Space`). Uses the compact notch window during testing; companion/settings/updater modules are kept disconnected.
- **`glide-ui-preview/`** — Standalone native Rust (`tiny-skia` + `fontdue` + Win32 layered window) floating liquid-glass UI preview with the GLIDE manta glider emblem, blinking eyes, smooth cross-faded optical refraction, `Float / Compact / Detail` modes, targeted `Confirm` prompt, and a `Shot` mode for clean screenshots.

## Run `engine`
```powershell
cd engine
cargo build --release --offline -p glide-app
.\target\release\glide.exe
```

## Run `glide-ui-preview`
```powershell
cd glide-ui-preview
cargo build --release --offline
.\target\release\glide-ui-preview.exe
```

- Click the glider/header to switch **Float ↔ Compact ↔ Detail**
- Click **Shot** inside Detail mode to freeze the glass frame and allow screenshots
- Press keys **1–7** while focused to preview states (**Ready / Listening / Thinking / Acting / Speaking / Confirm / Error**)
- Right-click the pill (or `Ctrl+C` in the terminal) to quit

## License
See [LICENSE](LICENSE) for full copyright and license terms.
