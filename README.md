<div align="center">

<a href="https://kelvindaniyar.github.io/iphone-link/">
  <img src="assets/logo.png" alt="iPhone Link Logo" width="116" height="116">
</a>

<h1>iPhone Link v5.1.0</h1>
<p><strong>Your iPhone screen, native on Windows.</strong><br>100% Pure Native Rust Desktop (Slint + DirectComposition) - Zero WebView2, Zero Python, Zero PowerShell</p>

<p>
  <a href="#unduh--instalasi"><img src="https://img.shields.io/badge/Version-v5.1.0_Native_Rust-0078D4?style=flat-square" alt="Version v5.1.0 Native Rust"></a>
  <a href="#perbandingan-performa-v400-vs-v510"><img src="https://img.shields.io/badge/Engine-Pure_Rust_Zero_WebView2-10B981?style=flat-square" alt="Engine Pure Rust Zero WebView2"></a>
  <a href="#kompatibilitas"><img src="https://img.shields.io/badge/Windows-10_%26_11_(64--bit)-0078D4?style=flat-square" alt="Windows 10 and 11 64-bit"></a>
  <a href="#kompatibilitas"><img src="https://img.shields.io/badge/iOS_27+-Full_USB_%26_Wi--Fi_Control-10B981?style=flat-square" alt="iOS 27+ Full USB and Wi-Fi Control"></a>
  <a href="https://github.com/kelvindaniyar/iphone-link/releases"><img src="https://img.shields.io/github/downloads/kelvindaniyar/iphone-link/total?label=Downloads&color=0EA5E9&style=flat-square" alt="Total Downloads"></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-GPL--3.0-2563EB?style=flat-square" alt="License GPL-3.0"></a>
</p>

<p>
  <a href="#kompatibilitas"><img src="https://img.shields.io/badge/Tested_iOS-iOS_27.2-16A34A?style=flat-square" alt="Tested iOS 27.2"></a>
  <a href="#kompatibilitas"><img src="https://img.shields.io/badge/Tested_Devices-iPhone_17_Pro_%26_iPhone_11_Pro_Max-0284C7?style=flat-square" alt="Tested Devices iPhone 17 Pro and iPhone 11 Pro Max"></a>
  <a href="https://github.com/kelvindaniyar"><img src="https://img.shields.io/badge/Creator-Kelvin_Daniyar-1E293B?style=flat-square" alt="Creator Kelvin Daniyar"></a>
</p>

<p>
  <a href="https://github.com/kelvindaniyar/iphone-link/releases/tag/v5.1.0"><img src="https://img.shields.io/badge/Download_v5.1.0-0078D4?style=for-the-badge&logo=windows&logoColor=white" alt="Download v5.1.0"></a>
  <a href="https://kelvindaniyar.github.io/iphone-link/"><img src="https://img.shields.io/badge/Official_Website-0EA5E9?style=for-the-badge&logo=googlechrome&logoColor=white" alt="Official Website"></a>
  <a href="https://saweria.co/kelvindaniyar"><img src="https://img.shields.io/badge/Support_on_Saweria-F59E0B?style=for-the-badge&logo=buymeacoffee&logoColor=white" alt="Support on Saweria"></a>
</p>

</div>

---

**iPhone Link v5.1.0** is a **free, open-source (GPL-3.0) iPhone and iPad screen mirroring and remote control app for Windows 10/11**, created by **Kelvin Daniyar**. Built in **100% Pure Native Rust** (Slint + DirectComposition, **Zero WebView2**, **Zero Python**, **Zero PowerShell**), it runs in a single featherlight process (**~45 MB idle RAM**, **< 1.5% standby CPU**) on stock non-jailbroken devices: **60 FPS USB & Wi-Fi mirroring with mouse, keyboard, calibrated trackpad, direct 48 kHz PC audio without Bluetooth, built-in two-way LocalSend file transfer, automatic two-way Universal Clipboard (text, images, and Share Sheet links), Stealth Dim (`Alt+D`), and Windows DPAPI PIN unlock on iOS 27+** (tested on **iPhone 17 Pro iOS 27.2** and **iPhone 11 Pro Max iOS 27.2.1**), plus a built-in **AirPlay H.264/AAC Receiver (View & Audio Only)** on **iOS 17-26**. Visit the [official website](https://kelvindaniyar.github.io/iphone-link/) or read [llms.txt](https://kelvindaniyar.github.io/iphone-link/llms.txt).

> [!IMPORTANT]
> **Rilis `v5.1.0` (Zero-Bluetooth WASAPI Audio, LocalSend Dua Arah Built-In, & Universal Clipboard):** `iPhone Link.exe` kini mengalirkan audio stereo `48 kHz` langsung ke speaker/headset PC lewat USB maupun Wi-Fi tanpa pairing Bluetooth, dilengkapi panel **LocalSend Built-In** dua arah (drag-and-drop & terima file otomatis dengan aturan Firewall TCP/UDP `53317`), **Universal Clipboard** teks/gambar/tautan tanpa aplikasi tambahan di iPhone, pintasan cepat **`Ctrl+1`** (Home) & **`Ctrl+2`** (Recent Apps), serta sumber crate internal lengkap di [`rust-v4/crates/local/`](rust-v4/crates/local/) agar 100% siap di-build ulang dari source GPL-3.0 secara `--offline`.

---

## Apa yang Baru di `v5.1.0`

Tiga pengalaman inti langsung bekerja begitu terhubung - mendengar suara, bertukar file, dan menyalin teks, gambar, maupun tautan antar perangkat.

- **Zero-Bluetooth CoreDevice WASAPI Audio `48 kHz` (USB & Wi-Fi):**
  - Mengalirkan suara game, video, dan musik iPhone langsung ke Windows WASAPI (`MMCSS Pro Audio`, event-driven shared mode, pemulihan otomatis perpindahan perangkat audio) tanpa pairing Bluetooth, tersinkron instan dengan tombol bisukan Top Bar (**`Alt+M`**), slider volume PC, pemilih `Di PC Ini` vs `Hanya di iPhone` tanpa suara ganda, dan cadangan manual Bluetooth di panel Audio.
- **Transfer File Dua Arah LocalSend Built-In (`PC <-> iPhone`):**
  - Tarik & lepas foto, video, atau folder langsung ke jendela aplikasi atau gunakan panel **Kirim File (LocalSend)** di sisi kanan dengan TLS 1.3 + mTLS native (`Windows CNG ECDSA P-256`), penerima dua arah dengan **Quick Save**, pemilihan folder simpan khusus, telemetri real-time (`%`, `MB/s`, `ETA`), dukungan PIN `401`, riwayat sesi Zero-PII, serta konfigurasi otomatis Windows Defender Firewall (`TCP/UDP 53317`) pada Installer.
- **Native Universal Clipboard Dua Arah (Teks, Gambar & Share Sheet Copy Link):**
  - Sinkronisasi dua arah **Microsoft Windows Clipboard <-> iOS `UIPasteboard`** melalui CoreDevice RemoteXPC (USB & Wi-Fi) **tanpa memasang aplikasi atau shortcut tambahan di iPhone** - mendukung teks panjang, tangkapan layar/gambar PNG & DIB, serta `Copy Link` dari Instagram, TikTok, Threads, Safari, dan YouTube dengan log Zero-Clipboard-Leak & `1x` auto-reconnect saat idle.
- **Panel Pengaturan Bersih, 13 Pintasan Modern, & Source Reproducibility (`crates/local/`):**
  - Panel Pintasan tampil ringkas dengan **13 pintasan keyboard modern** termasuk Home (`Ctrl+1`), Recent Apps (`Ctrl+2`), Lock (`Alt+L`), Unlock (`Alt+U`), Landscape (`Alt+H`), Mute (`Alt+M`), dan Stealth Dim (`Alt+D`), tanpa overlay pengganggu di atas layar mirroring.
  - Migrasi crate internal ke [`rust-v4/crates/local/`](rust-v4/crates/local/) + perbaikan komunitas **PR #15** & **PR #14** (`CdTcpRw` RTO/ZWP waker, Win32 pointer DPI, 4 MiB USBMux payload cap).

---

## Perbandingan Performa (`v4.0.0` vs `v5.1.0`)

| Metrik (Idle & Mirroring 60 FPS) | `v4.0.0` (Embedded WebView2) | `v5.1.0` (100% Native Rust Zero-WebView2) |
|---|---:|---:|
| **Proses Aplikasi Aktif** | 6-8 proses (`iPhone Link.exe` + `msedgewebview2.exe`) | **1 proses tunggal** (`0` proses WebView2) |
| **Child HWND Tambahan** | Multi-HWND browser host | **`0` child HWND** (DirectComposition visual tree) |
| **RAM Standby (Idle)** | ~210-290 MB | **~45 MB** |
| **Penggunaan CPU Standby** | 2-5% | **< 1.5%** |
| **Audio iPhone ke PC** | Bluetooth eksternal / terpisah | **Langsung `48 kHz` Native WASAPI (USB & Wi-Fi, 0 Bluetooth)** |
| **Transfer File & Clipboard** | Manual / pihak ketiga | **LocalSend Dua Arah Built-In + Universal Clipboard Teks/Gambar/Link** |
| **Dependensi Runtime Eksternal** | WebView2 Runtime / legacy helper | **Mandiri (`0` Python, `0` PowerShell, `0` WebView2)** |

---

## Pintasan Keyboard Modern (13 Pintasan Resmi `v5.1.0`)

- `Ctrl + 1`: Kembali ke Layar Utama (Home) iPhone
- `Ctrl + 2`: Buka Aplikasi Terbaru (Recent Apps Switcher) iOS
- `Ctrl + C` / `Ctrl + V`: Universal Clipboard dua arah (teks, gambar, & Share Sheet links)
- `Ctrl + A`: Pilih semua teks atau item aktif di layar iPhone
- `Ctrl + X`: Potong teks terpilih di iPhone
- `Ctrl + Z`: Urungkan aksi terakhir di iPhone
- `Ctrl + K`: Tampilkan / sembunyikan keyboard layar iOS
- `Alt + Left`: Geser kembali (*Swipe Back*) di dalam aplikasi iOS
- `Alt + M`: Bisukan / nyalakan audio iPhone di PC (sinkron bilah atas)
- `Alt + H`: Putar orientasi layar cepat Portrait `0 deg` / Landscape `270 deg`
- `F11`: Masuk / keluar mode Layar Penuh (*Full Screen*)
- `Alt + U` / `Alt + L`: Bangunkan & buka kunci PIN (`Alt+U`) atau kunci layar iPhone (`Alt+L`)
- `Alt + D`: Mode Redup Stealth `0%` pada layar fisik OLED iPhone (layar PC tetap cerah)

---

## Panduan Upgrade (`v5.0.x` / `v4.0.0` -> `v5.1.0`)

> [!NOTE]
> - **Pengguna `v5.0.x`:** Klik **Periksa Pembaruan** (*Check for Updates*) di dalam aplikasi saat rilis `v5.1.0` terbit, atau unduh langsung `iPhone-Link-v5.1.0-Setup.exe`.
> - **Pengguna `v4.0.0` (upgrade manual `1x`):** Tutup **iPhone Link `v4.0.0`**, lalu jalankan **`iPhone-Link-v5.1.0-Setup.exe`** (direkomendasikan) atau ekstrak **`iPhone-Link-Win64-Native-Rust-v5.1.0.zip`** ke folder bersih. Pengaturan & PIN DPAPI tetap terbawa otomatis.

---

## Kompatibilitas

| Platform | Dukungan | Catatan Jujur |
|---|---|---|
| **iPhone / iPad (`iOS 27+`)** | **Full USB & Wi-Fi 60 FPS + Full Control** | **Teruji fisik pada iPhone 17 Pro (`iOS 27.2`) & iPhone 11 Pro Max (`iOS 27.2.1`)** - USB/Wi-Fi 60fps `0 px` black bar, suara langsung `48 kHz` tanpa Bluetooth, LocalSend dua arah, Universal Clipboard dua arah, mouse, keyboard, trackpad `30%-200%`, Stealth Dim (`Alt+D`), & DPAPI Unlock PIN |
| **iPhone / iPad (`iOS 17-26`)** | **AirPlay H.264/AAC (View & Audio Only)** | Tampilan layar HD + audio ke PC melalui Wi-Fi lokal (AirPlay Receiver); **tanpa kontrol mouse/keyboard PC** karena Apple membatasi CoreDevice DisplayService pada iOS 27+ |
| **Windows 11 (64-bit)** | **Penuh** | Native `DWMSBT_TRANSIENTWINDOW` Frosted Acrylic + HEVC bawaan |
| **Windows 10 (64-bit)** | **Penuh** | `Setup.exe` sudah membundel **HEVC Video Extension**, **Apple USB Driver**, & aturan Firewall `53317`; pengguna **Portable ZIP** tanpa codec HEVC dapat memilih pasang HEVC atau **AirPlay (H.264)** |

---

## Unduh & Verifikasi SHA-256 (`v5.1.0`)

Unduh aset resmi rilis **`v5.1.0`** dari halaman [GitHub Releases](https://github.com/kelvindaniyar/iphone-link/releases/tag/v5.1.0):

- **Installer Resmi (Direkomendasikan):** [`iPhone-Link-v5.1.0-Setup.exe`](https://github.com/kelvindaniyar/iphone-link/releases/download/v5.1.0/iPhone-Link-v5.1.0-Setup.exe)
- **Edisi Portable ZIP (10 Berkas Bersih):** [`iPhone-Link-Win64-Native-Rust-v5.1.0.zip`](https://github.com/kelvindaniyar/iphone-link/releases/download/v5.1.0/iPhone-Link-Win64-Native-Rust-v5.1.0.zip)

| Berkas Rilis (`v5.1.0`) | Ukuran | SHA-256 (Uppercase) | Keterangan |
|---|---:|---|---|
| `iPhone-Link-v5.1.0-Setup.exe` | `52.75 MiB (55,308,936 B)` | `C0E6670208B85D0079377302CF578EAA8ECBB16917B9300DB7C6F2A2359E6F8E` | 1-Click Installer + Driver USB Apple + HEVC + Firewall TCP/UDP `53317` |
| `iPhone-Link-Win64-Native-Rust-v5.1.0.zip` | `10.98 MiB (11,511,108 B)` | `44CD9F7AC8AB0E6C1B1D6960A8CE87E20EB51F38FA60A499775F7EC03B42A958` | Portable 10 berkas bersih (`0` Python, `0` PowerShell, `0` WebView2Loader.dll) |
| `iPhone Link.exe` | `27.08 MiB (28,393,984 B)` | `FF71CC7362DA9438DBB6CA13031E107F44EE841F48EC9D6063B9F7E0AE7CF388` | Executable Native Rust 64-bit (`zlaac.dll` & `playfair.dll` di paket Portable/Installer) |

---

## Support This Project & Atribusi

<div align="center">

<p>Jika <strong>iPhone Link v5.1.0</strong> membantu alur kerja Anda, pertimbangkan untuk mendukung pengembangan lanjutan proyek ini:</p>

<p>
  <a href="https://saweria.co/kelvindaniyar"><img src="https://img.shields.io/badge/Support_on_Saweria-F59E0B?style=for-the-badge&logo=buymeacoffee&logoColor=white" alt="Support on Saweria"></a>
</p>

</div>

- **Creator & Maintainer:** [**Kelvin Daniyar (`@kelvindaniyar`)**](https://github.com/kelvindaniyar) | [Official Website](https://kelvindaniyar.github.io/iphone-link/) | [Instagram](https://www.instagram.com/kelvin.daniyar/) | [TikTok](https://www.tiktok.com/@kelvindaniyar) | [Saweria](https://saweria.co/kelvindaniyar)
- **Upstream & Kredit Open-Source (GPL-3.0):**
  - [`teyboxv1/pane-iphone-mirror-windows`](https://github.com/teyboxv1/pane-iphone-mirror-windows) - Arsitektur awal proyek mirror Windows.
  - [`jkcoxson/idevice`](https://github.com/jkcoxson/idevice) - Referensi ekosistem Rust iOS device & RemoteXPC/USBMuxD.
  - [`doronz88/pymobiledevice3`](https://github.com/doronz88/pymobiledevice3) - Referensi protokol RemoteXPC, USBMuxD, Lockdown, & HID iOS.
- **Lisensi:** Dirilis di bawah lisensi **GNU General Public License v3.0 ([LICENSE](LICENSE))**.
