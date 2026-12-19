<div align="center">

<h1>⚡ GEANZ Overdrive</h1>

[![Karya Estetik](https://img.shields.io/badge/Karya%20Oleh-Haseda%20(@haseda0)-E5B96F?style=for-the-badge&logo=github&logoColor=090B10)](https://github.com/haseda0)
[![Release](https://img.shields.io/github/v/release/haseda0/GEANZ-Overdrive?style=for-the-badge&label=Download%20v1.5.0&color=22C55E)](https://github.com/haseda0/GEANZ-Overdrive/releases/latest)
[![CI](https://img.shields.io/github/actions/workflow/status/haseda0/GEANZ-Overdrive/ci.yml?branch=main&style=for-the-badge&label=Windows%20CI)](https://github.com/haseda0/GEANZ-Overdrive/actions)
[![Bahasa](https://img.shields.io/badge/Native%20Rust-Win32%20%2B%20NtDll-EA580C?style=for-the-badge&logo=rust&logoColor=white)](src/)
[![RAM Daemon](https://img.shields.io/badge/RAM%20Daemon-~1.2%20MB-00E5FF?style=for-the-badge)](src/tray.rs)
[![Lisensi: MIT](https://img.shields.io/badge/Lisensi-MIT-94A3B8?style=for-the-badge)](LICENSE)

<p>
  <strong>Governor performa native Rust (~1.2 MB RAM) tanpa klik manual (Auto-Pilot), isolator proses anti-crash, pelindung RAM Flex-Mode 8 GB, serta pengalih 768p &amp; AMD FSR otomatis untuk mendobrak batas fisik laptop Windows low-spec — bebas gimik.</strong>
</p>

<p>
  <a href="README.md">🇺🇸 English Version</a> ·
  <a href="README.md#measured-benchmarks">Benchmark Nyata</a> ·
  <a href="README.md#quick-start">Cara Instal</a> ·
  <a href="README.md#safety--zero-ban-pledge">Keamanan &amp; Anti-Cheat</a>
</p>

<img src="assets/geanz-overdrive-hud.png" alt="Kokpit Telemetri GEANZ Overdrive v1.5" width="880" />

</div>

---

## Ringkasan Cara Kerja Otomatis (`v1.5 Auto-Pilot`)

* **Desktop & Coding (`1920×1080` Native):** Otomatis memprioritaskan app yang sedang fokus (`ABOVE_NORMAL`), mengisolasi bloat Windows & browser latar yang sedang diam ke **Core 1 + `EcoQoS`** (langsung pulih begitu diklik atau memutar suara), dan mengaktifkan `MinAnimate = 0` (`UI Snap: ON`).
* **Pelindung Flex-Mode Dual-Channel (`< 8 GB`):** Memicu trim working-set background secara otomatis mulai **`6,144 MB` (`6.0 GB`)** agar jalur `128-bit` Dual-Channel tetap lega untuk dynamic VRAM `Intel UHD` tanpa menyentuh aplikasi fokus, build tool, maupun audio WASAPI.
* **Saat Game Terbuka (`Fullscr: AUTO` + `Auto 768p: ON`):** Otomatis memakai timer OS `0.50 ms`, prioritas `HIGH`, `GpuPreference=2`, men-suspend overlay & browser diam, dan memindahkan output panel ke **`1366×768 Turbo` (`-49.4%` piksel GPU + hemat Watt TDP)** — lalu **otomatis mengembalikan `1920×1080`** begitu keluar game atau Alt-Tab > 3 detik.
* **Integrasi AMD FSR (`Magpie`):** Otomatis aktif di tray (`Win+Shift+A`) dengan `0s` delay dan hotkey instan **`Ctrl+Alt+S`** untuk meresize game *windowed* ke `720p` (`1280×720`) + *upscale* FSR ke 1080p.

---

<div align="center">

<img src="assets/haseda-signature.svg" alt="Dirancang oleh Haseda (@haseda0)" width="680" />

</div>
