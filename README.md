# TrimRAM

TrimRAM is a lightweight, native Windows utility written in Rust that periodically trims the working set of browsers and other memory-heavy desktop applications using the Win32 `EmptyWorkingSet` API.

It is designed to stay out of your way: compact interface, low background footprint, system tray support, and portable JSON configuration.

## Features

- **Multi-Profile Support** — Monitor and optimize multiple browsers or applications simultaneously from a single instance, each with its own interval, threshold, extended processes, and exclusion list.
- **Quick-Pick Target** — Automatically detects installed browsers (Chrome, Brave, Edge, Firefox, Herond, Opera, Vivaldi, Waterfox) and running processes sorted by memory usage.
- **One-Click Presets** — Switch between `Gentle`, `Balanced`, and `Aggressive` optimization presets, or configure custom intervals and memory thresholds.
- **Smart Auto-Pause Rules** — Automatically pause trimming when:
  - A fullscreen app or game is active (`SHQueryUserNotificationState`).
  - The target application window is currently in focus.
  - The laptop is running on battery power (`GetSystemPowerStatus`).
  - System RAM usage is below a configurable percentage threshold (`GlobalMemoryStatusEx`).
- **Live Telemetry & Sparkline** — View real-time working set, peak memory, process count, extended process usage, system RAM pressure, session & lifetime freed totals, and a mini usage sparkline.
- **Process Breakdown & Activity Log** — Click the process count to inspect individual PIDs and memory usage, or open the Activity Log to review recent trim events.
- **System Tray & Custom Toast** — Minimize to tray, start minimized (`--minimized`), single-instance enforcement, and a non-intrusive floating toast notification.
- **Global Hotkey** — Trigger an immediate manual trim anytime with `Ctrl+Alt+T`.
- **Multi-Language & Theme Support** — Light and Dark themes with built-in translations for English, Bahasa Indonesia, Deutsch, Español, Français, 日本語, 한국어, Português (Brazil), 简体中文, and 正體中文.
- **Portable Configuration** — Settings are stored in `trimram.json` alongside `TrimRAM.exe`, with built-in Export/Import backup support.

## Download & Install

Pre-built Windows installers (`TrimRAM_vX.Y.Z_Setup.exe`) are available on the [Releases](https://github.com/kangwara/TrimRAM/releases) page.

1. Download the latest setup executable from [Releases](https://github.com/kangwara/TrimRAM/releases).
2. Run the installer and follow the wizard (per-user install by default; no administrator privileges required).
3. Optionally enable **Start TrimRAM automatically with Windows (minimized to tray)** during setup or inside **Preferences**.

## Building from Source

### Prerequisites

- Windows 10 or Windows 11 (x64)
- [Rust toolchain](https://rustup.rs/) (MSVC target)
- [Inno Setup 6 or 7](https://jrsoftware.org/isinfo.php) (optional, only needed to build the installer)

### Compile the Binary

```powershell
cargo build --release
```

The compiled executable will be placed at `target\release\TrimRAM.exe`.

### Build the Windows Installer

After building the release binary, run the Inno Setup Compiler:

```powershell
ISCC.exe TrimRAM.iss
```

The installer will be generated in `dist\TrimRAM_v1.0.0_Setup.exe`.

## Important Notes

### How `EmptyWorkingSet` Works

TrimRAM uses the standard Windows `EmptyWorkingSet` API to ask the OS memory manager to trim pages from a target process's working set. Pages that are not actively needed are moved to the standby/modified page lists (or pagefile), freeing physical RAM for other applications without terminating the process or closing tabs.

Keep in mind that trimming does not magically reduce an application's true active memory demand: if a browser immediately needs those pages again, Windows will fault them back into RAM (soft page faults). For most systems, using a moderate interval (`Balanced` or `Gentle`) or enabling **Only when system RAM exceeds** gives the best balance between memory availability and responsiveness.

### Windows SmartScreen Warning

Release binaries are currently not code-signed with an EV/OV certificate. Because of this, Windows Defender SmartScreen may show a *"Windows protected your PC"* prompt when running the installer for the first time. You can inspect the full source code in this repository, build the executable yourself from source, or click **More info → Run anyway** if you trust the release.

## License

This project is licensed under the [MIT License](LICENSE).
