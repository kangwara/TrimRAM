<div align="center">
  <img src="TrimRAM.png" alt="TrimRAM Logo" width="88" />
  <h1>TrimRAM</h1>
  <p>A lightweight, native Windows utility that keeps browser memory usage under control — written in Rust.</p>

  <p>
    <a href="https://github.com/kangwara/TrimRAM/releases/latest">
      <img src="https://img.shields.io/github/v/release/kangwara/TrimRAM?style=flat-square&color=C25934&label=release" alt="Latest Release" />
    </a>
    <img src="https://img.shields.io/badge/platform-Windows%2010%20%2F%2011%20(x64)-1F242B?style=flat-square" alt="Platform" />
    <img src="https://img.shields.io/badge/built%20with-Rust-B7410E?style=flat-square" alt="Built with Rust" />
    <a href="LICENSE">
      <img src="https://img.shields.io/badge/license-MIT-4B5563?style=flat-square" alt="MIT License" />
    </a>
  </p>

  <p>
    <a href="https://github.com/kangwara/TrimRAM/releases/latest">Download</a> ·
    <a href="#features">Features</a> ·
    <a href="#how-it-works">How It Works</a> ·
    <a href="#build-from-source">Build from Source</a> ·
    <a href="SECURITY.md">Security</a> ·
    <a href="https://github.com/kangwara/TrimRAM/issues">Report Issue</a>
  </p>
</div>

---

Modern browsers chew through gigabytes of idle working-set memory. **TrimRAM** sits quietly in your Windows system tray, periodically calling the Win32 `EmptyWorkingSet` API on the apps you choose — without the bloat, separate per-browser builds, or dated UI.

## Features

- **Multi-profile monitoring** — track and optimize multiple browsers or apps (Brave, Chrome, Edge, Firefox, Herond, or any `.exe`) from a single instance.
- **Quick-pick target selector** — auto-detect installed browsers or pick directly from currently running processes.
- **Smart pause rules** — automatically skip trimming when:
  - A fullscreen app or game is active (`SHQueryUserNotificationState`).
  - The target window is currently in focus (`GetForegroundWindow`).
  - Your laptop is running on battery (`GetSystemPowerStatus`).
  - Total system RAM usage is below your chosen percentage threshold.
- **Presets & custom intervals** — switch between *Gentle*, *Balanced*, and *Aggressive*, or tune intervals from `500 ms` up to `2 h` and thresholds from `50 MB` to `5000 MB`.
- **Extended & excluded lists** — include helper processes or protect specific `.exe` names from ever being trimmed (supports comma-separated pasting).
- **Live diagnostics** — real-time Working Set vs. Peak meter, mini sparkline, system RAM pressure indicator, session & lifetime freed stats, **Process Breakdown** (PID list), and **Activity Log**.
- **Clean monochrome UI icons** — thin outline icons across menus, the Preferences sidebar, and primary action buttons, dynamically tinted for Light and Dark themes.
- **Modern About dialog** — displays a one-shot System Snapshot (RAM & Drive C: usage bars), all-time freed memory counter, quick links, and a **Copy info** button for bug reports.
- **Global hotkey & tray controls** — trigger an instant trim anywhere with `Ctrl+Alt+T`, custom floating toast notifications, and live tooltip stats in the system tray.
- **Single-instance & portable** — stores settings in `trimram.json` right next to the executable, with built-in Export/Import backup.
- **Multi-language UI with mini flags** — supports English, Bahasa Indonesia, Deutsch, Español, Français, Português (Brazil), 日本語, 한국어, 简体中文, and 正體中文, featuring crisp vector flag icons and lazy-loaded Windows CJK fonts (low RAM, zero `□□□` tofu boxes).
- **10-language TrimRAM installer** — custom-themed Inno Setup 7 wizard (including Bahasa Indonesia) that automatically syncs your chosen installer language to TrimRAM on first launch while preserving existing `trimram.json` settings on upgrade.

## Download & Install

Grab the latest release from [**Releases**](https://github.com/kangwara/TrimRAM/releases/latest):

- **Installer (`TrimRAM_v1.1.0_Setup.exe`)** — modern Inno Setup 7 wizard with adaptive Light/Dark theme, MIT License agreement page, 10 languages with automatic initial language sync, quick *GitHub* / *Report Bug* buttons, and an optional Desktop shortcut.
- **Background Startup (`--minimized`)** — enabling *Start TrimRAM automatically with Windows* (either during setup or in-app) launches TrimRAM silently in the system tray without popping up a window on boot.
- **Portable (`TrimRAM.exe`)** — drop it anywhere (including a USB drive). Configuration is saved locally in `trimram.json`.

> **SmartScreen note:** TrimRAM is not yet signed with a paid Code Signing certificate, so Windows Defender SmartScreen may show *"Unknown publisher"* on first run. Click **More info → Run anyway**, or build the executable yourself from source below.

## How It Works

TrimRAM enumerates matching process IDs via `ToolHelp`, reads each process's `WorkingSetSize`, and calls `EmptyWorkingSet` when your configured rules allow it.

**Be aware of the trade-off:** Windows moves trimmed memory pages to the standby list / page file rather than deleting them outright. Calling `EmptyWorkingSet` too aggressively on a PC that already has plenty of free RAM can increase page faults and slightly bump CPU usage. For most systems, using **Balanced** or enabling **Only when system RAM exceeds 70%** gives the best balance between low RAM usage and snappy responsiveness.

## Build from Source

### Requirements
- Windows 10/11 (x64)
- [Rust](https://rustup.rs/) (`x86_64-pc-windows-msvc`)
- Visual Studio C++ Build Tools
- *(Optional)* [Inno Setup 7](https://jrsoftware.org/isinfo.php) to compile the installer

### Compile

```powershell
git clone https://github.com/kangwara/TrimRAM.git
cd TrimRAM
cargo build --release
```

The compiled executable will be at `target\release\TrimRAM.exe`.

### Build the Installer (Optional)

```powershell
ISCC.exe TrimRAM.iss
```

The installer will be generated in `dist\`.

## Security

TrimRAM stores all settings locally in `trimram.json` and collects no telemetry. For supported versions, vulnerability reporting, and SmartScreen notes, see [SECURITY.md](SECURITY.md).

## Contributing & Feedback

Bug reports, translation fixes, and feature suggestions are welcome in [Issues](https://github.com/kangwara/TrimRAM/issues).

## License

Released under the [MIT License](LICENSE).
