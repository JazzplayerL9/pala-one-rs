# Pala One Rust Firmware

This is a minimalist, `no_std` Rust firmware for the **Pala One E-Reader**, built on top of the Heltec Wireless Paper (ESP32-S3) development board.

The goal of this firmware is to provide a fast, memory-safe, distraction-free reading experience utilizing the `esp-hal`, `esp-rtos` / `embassy`, `embedded-graphics`, and `littlefs2` ecosystems while maximizing flash space for books (**6.50 MiB** LittleFS).

## Features
- **Library Management**: `"Continue"` shortcut on the home screen, alphabetically sorted `.txt` / `.pbt` (PBT1) book list with `%` progress, debounced progress saves (flushed every 5 page turns, after 5 s idle, on exit, or before sleep), 2 KiB `.txt` + 4 KiB `.pbt` RAM read caching, and persistent backward page history.
- **Reading Typography & Anti-Ghosting**: Helvetica and OpenDyslexic fonts (`8pt`–`14pt`), adjustable line spacing (`+0px`–`+3px`), half paragraph gaps, Bionic Reading, 3 margin presets, Dark Mode, 180° screen rotation, Full / Minimal / Hidden reading status bar modes, and configurable periodic full refresh (`10`/`20`/`50` pages or `Off`).
- **Bookmarks & Reader Menu**: Triple-press while reading to toggle bookmarks, jump to saved bookmarks, or return to the book list.
- **Web Portal (Wi-Fi AP & Station)**:
  - Drag and drop `.txt`, `.pbt`, or `.epub` books (`.epub` is converted offline in the browser, with optional in-browser `.pbt` compression).
  - Search inside any book and jump directly to a phrase/chapter offset (or jump by percentage), plus download books (`Save`) and export bookmarks (`BM`).
  - Convert any PNG/JPG/WebP or `sleep.bin` into a 250×122 1-bit lock screen with Floyd-Steinberg dithering.
  - Configure home Wi-Fi via Web UI or Improv Wi-Fi Serial over USB (with network scanning and verified-before-save provisioning), with concurrent-upload `HTTP 409` protection on deletes/jumps and a 5-minute Upload inactivity timeout.
- **Battery & Sleep**: Factory-calibrated ADC (`AdcCalCurve`) LiPo OCV battery gauge (cached 60 s between status-bar reads) with charging/low-battery indicators, adaptive idle Light Sleep (`100 ms`–`5 s` + GPIO0 wake) when Wi-Fi is off, immediate Deep Sleep on lock (`LongPress`) with hold-to-unlock accidental-wake guard and compact padlock badge, optional **Keep Page** sleep view, and auto-resume to the last open book.
- **Statistics & About**: Tracks lifetime pages read and total button presses (persisted to flash), plus an About screen showing firmware version and button gestures.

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
3. Open a browser and navigate to `http://192.168.71.1/` (or the displayed Station IP).
4. Drag and drop `.txt`, `.pbt`, or `.epub` files to add books (keep **"Compress books as `.pbt`"** checked to fit ~2.5× more books).
5. Use **Find** or **Jump %** beside any book to seek directly to a passage, or use the **Lock Screen / Screensaver** card to customize `sleep.bin`.

## Credits & Attribution
- Built for the **Pala One** e-reader project by **Paul Lagier** ([pala-one-firmware](https://github.com/PaulLagier/pala-one-firmware)).
- The built-in sleep icon (`SLEEP_ICON` in `src/ui/sleep_icon.rs`), default button click timings, padlock badge geometry, LiPo OCV battery curve, and PBT1 packed-book specification are derived from `pala-one-firmware`.
- Bundled `OpenDyslexic` bitmap faces (`assets/fonts/`) are licensed under the **SIL Open Font License 1.1** (Copyright Abbie Gonzalez; see [`assets/fonts/OpenDyslexic-LICENSE`](assets/fonts/OpenDyslexic-LICENSE)).
- **Upstream notice**: Pala One design, branding, documentation, and paid Ko-fi project assets remain copyright © Paul Lagier. This firmware is shared for personal and educational use only; do not reupload or commercially redistribute paid project assets.
