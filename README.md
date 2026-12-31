# GLIDE × Streamlined BUADive Engine

Contains two standalone Rust subprojects:

- **`buadive-engine/`** — Streamlined copy of [BUADive](https://github.com/AliSharjeell/BUADive) (MIT License) with docs/training/scripts excluded, Companion/Settings/updater/app_control disconnected (not deleted), Dynamic Notch kept active for testing, free mouse enabled (`pointer_independent_mode = false`), streaming execution enabled, and Win32 hold-to-talk enabled (`Alt+Shift+Space`).
- **`glide-ui-preview/`** — Standalone native Rust (`tiny-skia` + `fontdue` + Win32 layered window) floating GLIDE liquid-glass UI preview featuring the folded manta glider emblem, blinking eyes, smooth cross-faded background optical refraction (19-tap Gaussian blur, chromatic dispersion, 165% saturation), `Float / Compact / Detail` modes, targeted `Confirm` prompt, and a `Shot` mode for clean screenshots.

## Run `buadive-engine`
```powershell
cd buadive-engine
cargo build --release --offline -p buadive-app
.\target\release\buadive.exe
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
`buadive-engine/` is based on BUADive, Copyright (c) 2026 Ali Sharjeel, licensed under the MIT License. See [LICENSE](LICENSE).
