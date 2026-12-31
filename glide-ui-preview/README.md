# GLIDE · Glass preview

This Windows 11 x64 preview is a standalone Rust application. It uses a layered Win32 window, tiny-skia and bundled Inter fonts. No engine checkout, webcam, microphone, model or network service is needed at runtime. Tracking, waveforms, transcripts and approvals use simulated data. Nothing is sent or deleted.

## Build and run

Install stable Rust for Windows MSVC and the Visual Studio C++ build tools with the Windows SDK. From the repository root in PowerShell run

```powershell
cargo run --release --locked --manifest-path .\glide-ui-preview\Cargo.toml
```

The first build downloads the locked dependencies. If you copied only this folder, run `cargo run --release --locked` from inside it.

## Explore

Click the header or press Enter to open and close the drawer. Right-click cycles through the seven scenes. Keyboard shortcuts work while the preview has focus.

| Key | Scene |
| --- | --- |
| 1 | Ready |
| 2 | Listening with simulated live transcription |
| 3 | Thinking with elapsed time |
| 4 | Acting with current tool |
| 5 | Speaking with a streaming reply |
| 6 | Review a draft before sending |
| 7 | Recover from a connection error |

- Hold Alt+Shift+Space to simulate push-to-talk. Release to return to Ready. Tap Mic for a latched listening preview.
- The three other switches independently preview head tracking, finger tracking and free mouse.
- Press Esc or click the square to stop. Press Q or Alt+F4 to exit.
- Press B to move between the top and bottom of the primary work area.
- Press S or choose **Allow screenshots**. Use Win+Shift+S or Print Screen within 45 seconds. Press S again to end capture early.

The glass samples the desktop area behind the full drawer in memory. Windows capture exclusion prevents visual feedback. During screenshot mode the backdrop freezes while the controls and animations remain live. No desktop samples are written to disk. If desktop sampling is unavailable the surface uses a translucent tint.
