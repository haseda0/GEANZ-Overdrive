<div align="center">

<h1>⚡ GEANZ Overdrive</h1>

[![Crafted By](https://img.shields.io/badge/Crafted%20By-Haseda%20(@haseda0)-E5B96F?style=for-the-badge&logo=github&logoColor=090B10)](https://github.com/haseda0)
[![Release](https://img.shields.io/github/v/release/haseda0/GEANZ-Overdrive?style=for-the-badge&label=Download%20v1.5.0&color=22C55E)](https://github.com/haseda0/GEANZ-Overdrive/releases/latest)
[![CI](https://img.shields.io/github/actions/workflow/status/haseda0/GEANZ-Overdrive/ci.yml?branch=main&style=for-the-badge&label=Windows%20CI)](https://github.com/haseda0/GEANZ-Overdrive/actions)
[![Language](https://img.shields.io/badge/Pure%20Rust-Win32%20%2B%20NtDll-EA580C?style=for-the-badge&logo=rust&logoColor=white)](src/)
[![Daemon Footprint](https://img.shields.io/badge/Daemon%20RAM-~1.2%20MB-00E5FF?style=for-the-badge)](src/tray.rs)
[![Tests](https://img.shields.io/badge/Tests-31%20Passing-22C55E?style=for-the-badge)](src/)
[![License: MIT](https://img.shields.io/badge/License-MIT-94A3B8?style=for-the-badge)](LICENSE)

<p>
  <strong>A 1.2 MB zero-touch native Rust performance governor, crash-safe process isolator, Flex-Mode RAM shield, and automatic 768p / AMD FSR cockpit built to push thin &amp; low-spec Windows laptops past their real silicon bottlenecks — with zero placebo registry hacks.</strong>
</p>

<p>
  <a href="README.id.md">🇮🇩 Baca dalam Bahasa Indonesia</a> ·
  <a href="#why-not-another-placebo-booster">Why This Works</a> ·
  <a href="#architecture">Architecture</a> ·
  <a href="#measured-benchmarks">Measured Proof</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="#safety--zero-ban-pledge">Safety Pledge</a>
</p>

<img src="assets/geanz-overdrive-hud.png" alt="GEANZ Overdrive v1.5 Dark GDI Telemetry Cockpit" width="880" />

</div>

---

## Why Not Another Placebo "Booster"?

Most Windows "game boosters" are bloated Electron/Python wrappers or blind `.bat` scripts that break Windows Update, delete browser logins, or apply placebo registry keys while leaving real hardware bottlenecks untouched.

**GEANZ Overdrive** targets the **actual physics walls** measured on thin Windows laptops (tested on a 2C/4T `Intel Core i3-1005G1` + `32 EU Intel UHD Graphics` + `12 GB Flex-Mode RAM` + `Intel Optane`):

1. **Shared `15W` PL1 Power & 2-Core Contention Wall**
   * On thin laptops, CPU + iGPU share a single ~15W long-duration package TDP after the ~28s Turbo window (`PL2`) expires. Background JavaScript timers, tray overlays, and update polling steal Core 0 time and package milliwatts.
   * **Fix — Zero-Touch Desktop Flow & Process Arena:** Instant `SetWinEventHook` priority boost for your active app family (`ABOVE_NORMAL`) while pinning Windows bloat (`SearchHost`, `Widgets`, `msedgewebview2`, `CrossDeviceResume`, `IGCCTray`) and **silent background browsers** (`Brave`, `Chrome`, `Edge` with no active audio) to Core 1 under Windows `EcoQoS` + Low I/O/Page priority — restoring the millisecond you click back or play sound.
2. **`32 EU` iGPU Pixel Fillrate Bottleneck (`2.07M` Pixels at 1080p)**
   * **Auto 768p Hardware Turbo (`CDS_FULLSCREEN`):** When any known game or fullscreen game launches (`OverdriveActive`), GEANZ Overdrive automatically switches panel output to `1366×768 @ 60Hz` (**`49.4%` fewer rendered pixels**) without altering Windows permanent display config, freeing shared TDP Watts — then automatically restores native `1920×1080` on Alt-Tab (`>3s`), exit, or shutdown.
   * **1-Click `720p / 540p` + AMD FSR Upscaler (`Magpie` Integration):** Automatically launches `Magpie.exe` in tray (`0s` delay, `FSR_EASU` + `FSR_RCAS`) and maps `Ctrl+Alt+S` to center a foreground game window at `1280×720` (`2.25×` fewer pixels) or `960×540` (`4×` fewer pixels) before dispatching `Win+Shift+A` FSR fullscreen scaling.
3. **8 GB Dual-Channel Flex-Mode Cliff (`8 GB + 4 GB = 12 GB`)**
   * Crossing 8,192 MB drops hybrid `8+4 GB` laptops from `128-bit` dual-channel into `64-bit` single-channel bandwidth — crippling iGPU performance.
   * **Fix — Proactive 6.0 GB Flex-Mode Shield:** Automatically trims cold background working sets (`EmptyWorkingSet`, moving cold pages to Optane/NVMe pagefile) starting at `6,144 MB` while sparing active foreground apps, build tools (`rustc`, `cargo`, `node`, `python`), `Magpie`, critical OS daemons, and WASAPI audio streams.
4. **Crash-Safe `NtSuspendProcess` Isolation + Precision Timer (`0.50 ms`)**
   * Only engages `0.50 ms` timer resolution (`NtSetTimerResolution`) and suspends non-critical background overlays/hogs (`TranslucentTB`, `PowerToys.*`, `OneDrive`, `CrossDeviceResume`, idle silent browsers) during active Overdrive / Focus Lock (`Ctrl+Alt+O`), guarded by:
     * **WASAPI `IAudioSessionManager2` Check** — never freezes music, voice chat, or browser video audio.
     * **Write-Ahead Crash Journal + `PID + CreationTime` Check** — recovers cleanly even after a hard power loss without touching recycled PIDs.

---

## Architecture

```mermaid
flowchart LR
    FG["SetWinEventHook (<10ms FG Change)"] --> SM["Governor State Machine"]
    SM -->|"Desktop / Coding (Standby)"| DF["Desktop Flow: Boost Active App + Core-1 EcoQoS Park for Bloat & Silent Browsers"]
    SM -->|"Game Detected (Auto-Pilot)"| OD["Overdrive: HIGH_PRIORITY + 0.50ms Timer + GpuPreference=2"]
    OD --> SP["NtSuspendProcess + WASAPI Audio Guard + CreationTime Journal"]
    OD --> DSP["Auto Display 1366x768 Turbo (-49.4% Pixels) -> Auto 1080p Restore"]
    DF & OD --> RAM["6.0 GB Flex-Mode Dual-Channel Guard (EmptyWorkingSet -> Optane/NVMe)"]
    HUD["Double-Buffered Win32 Cockpit HUD / CLI"] <-->|"Named Pipe JSON (\\.\pipe\geanz-overdrive-v1)"| DAEMON["geanz-overdrive.exe (~1.2 MB Resident)"]
```

---

## Measured Benchmarks

All metrics below were measured directly on reference hardware (`Intel Core i3-1005G1`, `Intel UHD Graphics` `31.0.101.2145`, `12,055 MB` Flex-Mode RAM, `Intel Optane O:\` + NVMe `C:\`, Windows 11 Build `26300`):

| Check / Capability | Command | Verified Result |
| :--- | :--- | :--- |
| **Rust Unit Test Suite** | `cargo test --locked` | **31 passed, 0 failed** (`0.05s`) |
| **Strict Clippy Lint** | `cargo clippy --all-targets -- -D warnings` | **0 warnings, 0 errors** |
| **Daemon Resident Footprint** | `geanz-ctl --status` | **`1.0 – 1.2 MB` Working Set** |
| **Desktop Flow Isolation** | `geanz-ctl --status` | **`19` bloat/background processes + `9` idle browser procs parked on Core 1 (`EcoQoS`)** |
| **Focus Lock (`Ctrl+Alt+O`)** | `geanz-ctl --force-boost` -> `--standby` | **`27` hogs suspended cleanly at `0.50 ms` timer -> `0` leftover on release** |
| **Live Flex-Mode Trim** | `geanz-ctl --relief-now` | **`60–63` background working sets trimmed -> `-303 to -511 MB` (`~5.74 GB` active / `6.3 GB` free)** |
| **Hardware 768p Switch** | `geanz-ctl --display-768p` / `--display-1080p` | **Clean `1366×768` switch (`CDS_FULLSCREEN`) & native `1920×1080` restore** |
| **Built-in Micro-Bench** | `geanz-ctl --bench` | **CPU 4T `1469–1623 Mops/s`, Optane `O:\Temp` `1625–1830 MB/s` read / `260–267 MB/s` sync-write** |

---

## Quick Start

### Option A: Download Prebuilt Binaries ([Releases](https://github.com/haseda0/GEANZ-Overdrive/releases/latest))
1. Download `GEANZ-Overdrive-v1.5.0-win64.zip` from **Releases** and extract `geanz-overdrive.exe` + `geanz-ctl.exe`.
2. *(Optional for Shader Upscaling)*: Download [Magpie v0.13.0](https://github.com/Blinue/Magpie/releases) into `%LOCALAPPDATA%\GEANZ-Overdrive\magpie\` — GEANZ Overdrive automatically configures `0s` countdown + AMD FSR (`scalingMode: 1`) and launches it silently in tray.
3. Run once to install autostart + launch the tray daemon & cockpit:
```powershell
.\geanz-ctl.exe --install-startup
.\geanz-ctl.exe --start-daemon
.\geanz-overdrive.exe --hud
```

### Option B: Build from Source (Rust `edition = 2021`)
```powershell
git clone https://github.com/haseda0/GEANZ-Overdrive.git
cd GEANZ-Overdrive
cargo test --locked
cargo clippy --all-targets -- -D warnings
cargo build --release
```

---

## Hotkeys & CLI Reference

| Hotkey / Command | Action |
| :--- | :--- |
| **`Ctrl + Alt + O`** / `--force-boost` / `--standby` | Toggle **Focus Lock / Manual Overdrive** for heavy compiles, editing, or any app |
| **`Ctrl + Alt + G`** | Boost & permanently whitelist current foreground app as a tracked game (`GpuPreference=2`) |
| **`Ctrl + Alt + S`** / `--scale-720p` / `--scale-540p` | Center active window to `1280×720` (`960×540`) & auto-trigger **Magpie AMD FSR** (`Win+Shift+A`) |
| `geanz-ctl --status` | Print live JSON telemetry (CPU MHz, RAM vs 8 GB cliff, isolated/suspended counts, display res) |
| `geanz-ctl --relief-now` | Immediate Flex-Mode working-set trim (`< 6 GB` target) |
| `geanz-ctl --display-768p` / `--display-1080p` | Toggle non-persistent `1366×768` Hardware Turbo / `1920×1080` |
| `geanz-ctl --bench` | Run multi-thread CPU, RAM stream, and temp/Optane direct disk benchmark |
| `geanz-ctl --uninstall` / `--shutdown` | Cleanly release locks, restore display to 1080p, and exit/remove startup task |

---

## Safety & Zero-Ban Pledge

- **No UAC bypasses & no kernel drivers:** Runs strictly in standard Windows user-space (`IsAdmin=False` compatible).
- **Anti-cheat safe:** Never injects DLLs, hooks DirectX APIs inside game processes, or modifies memory of game binaries. Online anti-cheat games (`Valorant`, `PointBlank`, `CS2`, `Roblox`) only receive legal OS `SetPriorityClass`, `GpuPreference=2`, and background Core-1 isolation.
- **Zero data loss:** Startup disable/enable (`HKCU\...\Run`), `MinAnimate` Snap, and `GpuPreferences` always create JSON backups in `%LOCALAPPDATA%\GEANZ-Overdrive\` and clean rollback commands exist in `geanz-ctl`.

---

<div align="center">

<img src="assets/haseda-signature.svg" alt="Engineered by Haseda (@haseda0)" width="680" />

<br />

<sub>Built with Rust by <strong>Haseda (<a href="https://github.com/haseda0">@haseda0</a>)</strong> · Part of the <a href="https://github.com/haseda0/GEANZ-AI">GEANZ Ecosystem</a> · Licensed under <a href="LICENSE">MIT</a></sub>

</div>
