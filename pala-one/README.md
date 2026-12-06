# Pala One Rust Firmware

This is a minimalist, `no_std` Rust firmware for the **Pala One E-Reader**, built on top of the Heltec Wireless Paper (ESP32-S3) development board.

The goal of this firmware is to provide a fast, memory-safe, distraction-free reading experience utilizing the `esp-hal`, `esp-rtos` / `embassy`, `embedded-graphics`, and `littlefs2` ecosystems while maximizing flash space for books (**6.50 MiB** LittleFS).

## Features
- **Library & Reading**: `"Continue"` shortcut on the home screen, alphabetically sorted `.txt` / `.pbt` (PBT1) book list with `* ` recent marker and `%` progress, deterministic layout-stamped per-book page offset cache (`PC01` + CRC-32) with exact 1-based page numbers (`N/Total`) and exact backward paging, 2-slot LRU `BookStream` chunk caching (2 KiB `.txt` / 4 KiB `.pbt` + idle next-page prefetch), and deferred flash progress saves (`.p` every 5 turns; `.pc` on idle/menu/exit/sleep).
- **Reading Typography & Anti-Ghosting**: Unicode punctuation/zero-width filtering, Helvetica and OpenDyslexic fonts (`8pt`–`14pt`), adjustable line spacing (`+0px`–`+3px`), half paragraph gaps, **Paragraph Indent**, **Justify Text**, Bionic Reading, 3 margin presets, Dark Mode, 180° screen rotation, Full / Minimal (`2px` progress bar) / Hidden reading status bar modes, and configurable periodic full refresh (`10`/`20`/`50` pages or `Off`).
- **Bookmarks, Chapters & Reader Menu**: Triple-press while reading to toggle bookmarks, jump to saved bookmarks or **Chapters** (`/.<book>.toc`), skip **Jump ±10%**, trigger full **Index Book** pagination (or **Scan Chapters** on already-indexed books), or return to the book list (with automatic full refresh when opening/closing overlays).
- **Web Portal (Wi-Fi AP & Station)**:
  - Reachable at **`http://pala-one.local/`** (mDNS / DNS-SD) or IP (`192.168.71.1` in AP mode).
  - Batch drag-and-drop multiple `.txt`, `.pbt`, or `.epub` books (`.epub` converts offline in the browser with EPUB 3 `nav.xhtml` / EPUB 2 `toc.ncx` TOC extraction; `.txt` auto-extracts chapter/Roman headings, with optional `.pbt` compression).
  - View cached page counts (`p.cur/total`), pre-**Index** books, **Clear Page Caches**, search inside any book, jump directly to a **1-based page number** (`42`), percentage (`50%`), or **Chapter** (`Ch`, with **Scan Book** for previously uploaded books), manage bookmarks interactively (`BM` modal: add, jump, delete, export), **Reset** progress, **Rename** books (preserving sidecars), and download books (`Save`).
  - Convert any PNG/JPG/WebP or `sleep.bin` into a 250×122 1-bit lock screen with Floyd-Steinberg dithering.
  - Edit all 15 **Reader Settings** (`GET/POST /settings`), view live battery %, firmware version & reading stats (`GET /info`), configure or forget home Wi-Fi via Web UI (**Scan** nearby networks, manual SSID, or **Forget Wi-Fi** `/wifi/clear`) or Improv Wi-Fi Serial over USB from any unlocked screen (with network scanning and verified-before-save provisioning), with concurrent-upload `HTTP 409` protection on deletes/renames/jumps and a 5-minute Upload inactivity timeout.
- **Battery, Clock Scaling & Sleep**: Factory-calibrated ADC (`AdcCalCurve`) with post-Wi-Fi `ADC2` recovery/timeout, 60 s battery cache with charging/low-battery indicators, dynamic CPU scaling (`80 MHz` reading/idle, `240 MHz` burst for layout/prefetch/Wi-Fi), immediate Deep Sleep on lock (`LongPress`) with hold-to-unlock accidental-wake guard and compact padlock badge, zero-flash **Keep Page** warm wake, and single-shot resume (`/.wake_book`).
- **Statistics & About**: Tracks lifetime pages read, total button presses, and sessions (alongside book count and free LittleFS space), plus an About screen showing firmware version and button gestures.

## Hardware Requirements
- **Heltec Wireless Paper** (v1.1 or v1.2; defaults to `BoardRevision::V1_2` in [`src/bin/main.rs`](src/bin/main.rs), selectable as `BoardRevision::V1_1`) — ESP32-S3 with 250×122 e-ink display.
- Optional 3D printed Pala One enclosure and custom tactile button.

## Setup and Flashing
This project uses the `esp-hal` ecosystem. To flash the firmware to your board, you will need the standard Rust embedded toolchain for ESP32 (`espup`) and `espflash`:

```sh
cargo run --release -p pala-one
```

Or build and flash without opening the serial monitor:

```sh
cargo build --release -p pala-one
espflash flash --partition-table pala-one/partitions.csv target/xtensa-esp32s3-none-elf/release/pala-one
```

## Controls
- **Short Press**: Next item, turn page, or scroll down lists.
- **Double Press**: Select menu item, toggle setting, go back one page while reading, or reset Wi-Fi to AP mode on Upload screen.
- **Triple Press**: Open Reader Menu (while reading) or return to the Library (saves settings when leaving Settings).
- **Long Press** (>850 ms): Lock the device and enter Deep Sleep immediately (hold ~750–850 ms on wake to unlock).
- **Statistics / About**: Any press returns to the Library.

## Uploading Books & Screensavers
1. In the main Library menu, select **Upload** (press button during Wi-Fi connect to cancel).
2. Connect your computer or smartphone to the **Pala-One** Wi-Fi network (or use saved Station Wi-Fi).
3. Open a browser and navigate to `http://pala-one.local/` (or `http://192.168.71.1/` / the displayed Station IP).
4. Drag and drop `.txt`, `.pbt`, or `.epub` files to add books (keep **"Compress books as `.pbt`"** checked to fit ~2.5× more books).
5. Use **Find**, **Jump** (enter a page number or `%`), **Reset**, or **Rename** beside any book, or use the **Lock Screen / Screensaver** card to customize `sleep.bin`.

## Credits & Attribution
- Built for the **Pala One** e-reader project by **Paul Lagier** ([pala-one-firmware](https://github.com/PaulLagier/pala-one-firmware)).
- The built-in sleep icon (`SLEEP_ICON` in `src/ui/sleep_icon.rs`), default button click timings, padlock badge geometry, LiPo OCV battery curve, and PBT1 packed-book specification are derived from `pala-one-firmware`.
- Bundled `OpenDyslexic` bitmap faces (`assets/fonts/`) are licensed under the **SIL Open Font License 1.1** (Copyright Abbie Gonzalez; see [`assets/fonts/OpenDyslexic-LICENSE`](assets/fonts/OpenDyslexic-LICENSE)).
- **Upstream notice**: Pala One design, branding, documentation, and paid Ko-fi project assets remain copyright © Paul Lagier. This firmware is shared for personal and educational use only; do not reupload or commercially redistribute paid project assets.
