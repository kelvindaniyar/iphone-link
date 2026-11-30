Rilis **`iPhone Link v5.1.0`** menghadirkan **dukungan Linux (Beta)**: iPhone Link kini berjalan native di **Kali Linux, Ubuntu, Linux Mint, Debian** dan distro turunan Debian lainnya, di sesi **Wayland maupun X11**. Versi Windows tetap membawa seluruh fitur `v5.0.2`, ditambah perbaikan audio, USB, dan auto-updater.

> **Catatan Update Pengguna `v5.0.x` -> `v5.1.0`:**
> Pengguna Windows **`v5.0.0` / `v5.0.1` / `v5.0.2`** dapat langsung memperbarui via **Periksa Pembaruan** (*Check for Updates*) di dalam aplikasi, atau mengunduh **`iPhone-Link-v5.1.0-Setup.exe`** / **`iPhone-Link-Win64-Native-Rust-v5.1.0.zip`** di bawah ini. Pengguna Linux cukup memasang **`iphone-link_5.1.0_amd64.deb`**.

---

## Ringkasan Peningkatan Utama `v5.1.0`

1. **Dukungan Linux (Beta) — Kali, Ubuntu, Mint, Debian:**
   - UI Slint yang sama dengan Windows di Wayland & X11 (drag jendela, minimize, fullscreen, drawer pengaturan).
   - Mirroring USB `iOS 27+` via `usbmuxd`; video HEVC/H.264 didecode FFmpeg sistem (`libavcodec`) dan otomatis diperkecil seukuran jendela agar hemat CPU.
   - Kontrol sentuh (klik & geser) serta keyboard ke iPhone, termasuk Enter, Backspace, Tab, Esc, panah, Home/End, PageUp/PageDown.
   - Data aplikasi mengikuti standar XDG (`~/.local/share/iphone-link`); berkas pairing Wi-Fi yang berisi kunci privat disimpan dengan izin `0600`.
   - Paket `.deb` (dibangun di Ubuntu 22.04, `glibc 2.35`) dengan ikon dan entri menu aplikasi.
2. **Perbaikan yang Juga Berlaku di Windows:**
   - Audio AAC tidak lagi terpotong setengah (perhitungan frame/sampel diperbaiki).
   - Upload DDI via `CdTcpRw` tidak lagi bisa menggantung (timer retransmisi RTO selalu aktif).
   - Batas ukuran paket `usbmux` `4 MB` terhadap data rusak.
   - Pemanggilan fungsi Win32 yang tidak tersedia kini aman (sebelumnya pointer NULL dipanggil langsung).
   - Auto-updater tidak pernah menawarkan paket Linux (`.deb` / `.AppImage`) ke pengguna Windows.

---

## Status Fitur Linux (Beta)

| Fitur | Status |
|---|---|
| Mirroring USB `iOS 27+` (HEVC/H.264 via FFmpeg) | Tersedia (Beta) |
| Kontrol sentuh & keyboard ke iPhone | Tersedia (Beta) |
| Wayland & X11, fullscreen, minimize, drawer | Tersedia |
| Audio iPhone ke PC (PulseAudio / PipeWire) | Tersedia (Beta) |
| Wi-Fi RemotePairing | Tersedia (Beta) |
| AirPlay Receiver `iOS 17-26` | Belum tersedia |
| OCR copy, paste clipboard PC, grab link | Belum tersedia |
| Unlock PIN tersimpan, tray icon, auto-updater | Belum tersedia |

Instalasi Linux:

```bash
sudo apt install ./iphone-link_5.1.0_amd64.deb
iphone-link
```

---

## Tabel Aset Rilis & Verifikasi SHA-256 Resmi (`v5.1.0`)

| Berkas Rilis | Keterangan | Ukuran | SHA-256 |
|---|---|---:|---|
| **`iPhone-Link-v5.1.0-Setup.exe`** | *1-Click Offline Installer* Windows | `TODO` | `TODO` |
| **`iPhone-Link-Win64-Native-Rust-v5.1.0.zip`** | *Portable Archive* Windows | `TODO` | `TODO` |
| **`iphone-link_5.1.0_amd64.deb`** | Paket Linux (Debian 12+, Ubuntu 22.04+, Mint 21+, Kali) | `9,351,272 B` (`8.92 MB`) | `AEB08E480F36CEDA900DC084C07A54EC1EBD213D5F8EE6B4896BA1A96AC8184B` |

---

## Kredit, Dukungan, & Lisensi

- **Creator & Maintainer:** **Kelvin Daniyar** ([https://github.com/kelvindaniyar](https://github.com/kelvindaniyar))
- **Dukung Pengembangan:** [Saweria (`saweria.co/kelvindaniyar`)](https://saweria.co/kelvindaniyar)
- **Upstream Open-Source Credits (GPL-3.0):**
  - [`teyboxv1/pane-iphone-mirror-windows`](https://github.com/teyboxv1/pane-iphone-mirror-windows)
  - [`jkcoxson/idevice`](https://github.com/jkcoxson/idevice)
  - [`doronz88/pymobiledevice3`](https://github.com/doronz88/pymobiledevice3)
- **Lisensi:** **GNU General Public License v3.0 (GPL-3.0)**
