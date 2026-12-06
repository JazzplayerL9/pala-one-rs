# Pala One Rust Firmware (`pala-one-rs`)

A minimal, `no_std` Rust firmware for the **Pala One** ESP32-S3 e-reader (Heltec Wireless Paper v1.1 / v1.2; `BoardRevision::V1_2` default in `pala-one/src/bin/main.rs`), built on `esp-hal`, `esp-rtos` / `embassy`, `embedded-graphics`, and `littlefs2`.

## Why This Exists

The original C++ [`pala-one-firmware`](https://github.com/PaulLagier/pala-one-firmware) packs a huge feature set (BLE companion app, OTA updates, C ELF app loader, 11 runtime languages, etc.) into dual OTA partitions (`0x1D0000` × 2 = **3.625 MiB** reserved for firmware).

**`pala-one-rs` takes the opposite approach:** keep the core reading experience lean, fast, and memory-safe — leaving maximum flash available for **books**:

| Firmware | App Partition Layout | Binary Size | Book Storage (`spiffs`/LittleFS) |
| :--- | :--- | :--- | :--- |
| `pala-one-firmware` (C++) | Dual OTA (`0x1D0000` × 2 = 3.625 MiB) | ~1.5–1.8 MiB per slot | 4.31 MiB (`0x450000`) |
| `pala-one-rs` (Rust) | Single `factory` (`0x170000` = 1.44 MiB) | **~839 KiB** (`858,736` B, 56.97%) | **6.50 MiB** (`0x680000`, +50% raw / ~15+ MiB with `.pbt`) |

> **Note:** [`pala-one/partitions.csv`](pala-one/partitions.csv) allocates `0x170000` (~1.44 MiB / `1,507,328` B) for the `factory` app (leaving **~633 KiB** / `648,592` B of headroom) and `0x680000` (**6.50 MiB**, starting at `0x180000`) for LittleFS book storage.

---

## Features

- **Minimalist, Fast Reading**:
  - Smart punctuation normalization, word/hyphen wrapping, deterministic layout-stamped per-book page offset cache (`/.<book>.pc`, `PC01` + CRC-32) with exact 1-based page numbers, exact backward paging, full refreshes around Reader overlays/exit, and deferred post-redraw progress saves (`.p` every 5 page turns; `.pc` on 5 s idle, menu, exit, or sleep).
  - **Quick Resume & Sorted Library**: `"Continue: <book>"` shortcut at the top of the home menu and alphabetically sorted book list showing per-book `%` progress (marking the active book with `* `).
  - **Buffered Book Streams & Fast Display**: Two-slot LRU `BookStream` chunk cache (2 KiB `.txt` / 4 KiB `.pbt` with CRC-32 verification and idle next-page prefetch), direct `NorFlash` writes, 10 MHz SPI e-ink transfers, and no-op refresh suppression (`ButtonAction`).
- **Typography & Display Settings**:
  - 2 font families (**Helvetica** & **OpenDyslexic**), 4 font sizes (`8pt`–`14pt`), adjustable line spacing (`+0px` to `+3px`), **Half Paragraph Gaps**, **Paragraph Indent**, **Justify Text**, **Bionic Reading**, 3 margin presets (`Narrow`, `Normal`, `Wide`), Dark Mode, 180° screen rotation, Full / Minimal / Hidden status bar modes, configurable **Auto Full-Refresh** (`10`/`20`/`50` pages or `Off`), Sleep Timer (`1`/`2`/`5`/`15`/`30` min or `Never`), and **Sleep View** (`Screensaver` vs. `Keep Page`).
- **Bookmarks, Chapters, Statistics & About**:
  - Triple-press in a book to add/remove bookmarks, jump to saved bookmarks or **Chapters** (`/.<book>.toc`), skip **Jump ±10%**, trigger full **Index Book** pagination (or **Scan Chapters** on existing books), or return to your book list.
  - Persisted **Statistics** screen (lifetime pages read, total button presses, sessions, library book count & free flash) and **About** screen (firmware version + gesture cheat sheet).
- **Web Portal (AP & Station)**:
  - Drag-and-drop **batch multi-file upload** for `.txt`, `.pbt`, or `.epub` books (**`.epub` files convert offline in the browser with EPUB 3 `nav.xhtml` / EPUB 2 `toc.ncx` chapter extraction**, `.txt` auto-detects chapter/Roman headings, and optional one-click **`.pbt` compression**).
  - **In-Book Search, Jump, Bookmarks, Chapters, Rename & Export**: Stream any `.txt` or `.pbt` book in the browser, search for a phrase or chapter heading, jump directly to a **1-based page number** (`page=N`), percentage (`pct=P`), or **Chapter** (`Ch` with **Scan Book** for previously uploaded books), manage bookmarks interactively (`BM` modal: add, jump, delete, export), pre-**Index** books, **Clear Page Caches**, **Reset** reading progress, **Rename** books, or download books (`Save`).
  - **Lock Screen / Screensaver Utility**: Convert any PNG/JPG/WebP (or 3904-byte `sleep.bin`) into a 250×122 1-bit lock screen with Floyd-Steinberg dithering and live preview.
  - Configure home Wi-Fi credentials (including live **2.4 GHz Wi-Fi Scan** via `/wifi/scan` and one-click **Forget Wi-Fi** via `/wifi/clear`), edit all 15 **Reader Settings** in the browser (`GET/POST /settings`), view live battery %, device version & reading stats (`GET /info`), live free LittleFS space, and cached per-book page/percent progress (`p.cur/total`), with `HTTP 409` concurrency guards.
  - Local **mDNS** (`http://pala-one.local/` + `_http._tcp.local` DNS-SD), captive-portal DNS + DHCP in `Pala-One` AP mode (`192.168.71.1`), button-cancellable Station connection, automatic 5-minute upload inactivity sleep timeout, plus global Improv Wi-Fi Serial provisioning over USB from any unlocked screen (with network scanning and verified-before-save credentials).
- **Battery & Power Management**:
  - Calibrated ESP32-S3 ADC (`AdcCalCurve`) with post-Wi-Fi `ADC2` register restoration + bounded timeout, 11-sample trimmed-mean filtering, 60 s status-bar read cache, 20-point LiPo OCV gauge, EMA smoothing, and charging bolt / low-battery `!` indicators.
  - Dynamic ESP32-S3 CPU scaling (`80 MHz` active reading/idle, `240 MHz` RAII bursts for page layout, `.pbt` prefetch, and active Wi-Fi/Upload) and Wi-Fi power-domain isolation (`wifi_force_pd`) when idle.
  - True ESP32-S3 **hardware Light Sleep** between page turns (`IRAM` `XTAL`/BBPLL-gating sequence waking on `GPIO0`, `RTC` timer, or `UART0` USB serial), immediate Deep Sleep on Lock (`LongPress` > 850 ms) with a compact padlock badge, hold-to-unlock accidental-wake guard (~750–850 ms), single-shot `/.wake_book` resume, and zero-flash warm wake when **Keep Page on Sleep** is enabled.
- **Safe Storage Recovery**: If LittleFS fails to mount, boots into a two-step recovery menu (**Try Again** vs. confirmed **Erase Storage**) instead of silently formatting.

---

## Controls

Single-button gestures captured by the `GPIO0` `AnyEdge` ISR ring buffer (`64` slots) in [`pala-one/src/input.rs`](pala-one/src/input.rs) and decoded by [`pala_core::input::ButtonClassifier`](pala-core/src/input.rs) (`14 ms` debounce, `175 ms` inter-click gap, `550 ms` max multi-click sequence, `850 ms` long press):

- **Short Press (1×)**: Next item, next page, or scroll down lists.
- **Double Press (2×)**: Select menu item, toggle setting, go back one page while reading, or reset Wi-Fi to AP mode on the Upload screen.
- **Triple Press (3×)**: Open the Reader Menu (while reading) or return to the Library (saves settings when leaving Settings).
- **Long Press (>850 ms)**: Lock and enter Deep Sleep immediately (hold ~750–850 ms on wake to unlock).
- **Statistics / About**: Any press returns to the Library.

---

## Workspace Layout

- [`pala-one`](pala-one/README.md) — Main ESP32-S3 firmware binary (`esp-rtos` / Embassy async loop, dynamic `80/240 MHz` CPU scaling, UI, `BookStream`, LittleFS2, Wi-Fi/HTTP/mDNS/DNS/DHCP/Improv).
- [`pala-core`](pala-core/Cargo.toml) — Hardware-independent (`no_std`) codecs (`DeviceSettings`, `PBT1` + CRC-32, `PC01` page cache, `.toc` chapters), Unicode typography filter (`text_util`), timestamped button classifier, mDNS/DNS-SD responder, Improv Wi-Fi Serial codec/parser, LiPo OCV battery monitor, URL/HTTP/JSON helpers, and bookmarks (`57` host unit tests).
- [`boards/heltec-wireless-paper`](boards/heltec-wireless-paper/Cargo.toml) — Board support and 250×122 e-ink display driver (`HeltecDisplay`).

For a deep dive into how everything works, see [`ARCHITECTURE.md`](ARCHITECTURE.md).

---

## Building, Flashing & Testing

Requires the `esp` Rust toolchain via `espup` (`xtensa-esp32s3-none-elf`) and `espflash` (if you have a Heltec Wireless Paper v1.1 board, switch `BoardRevision::V1_2` to `BoardRevision::V1_1` in [`pala-one/src/bin/main.rs`](pala-one/src/bin/main.rs)):

```sh
# Build, flash release firmware, and open serial monitor
cargo run --release -p pala-one

# Or build and flash without opening the monitor
cargo build --release -p pala-one
espflash flash --partition-table pala-one/partitions.csv target/xtensa-esp32s3-none-elf/release/pala-one

# Run workspace lints
cargo clippy --workspace -- -D warnings

# Run pure host unit tests (no hardware required)
RUSTUP_TOOLCHAIN=stable RUSTFLAGS="" cargo test -p pala-core --target x86_64-unknown-linux-gnu
```

---

## Credits & License

- Built for the **Pala One** e-reader project created by **Paul Lagier** ([`pala-one-firmware`](https://github.com/PaulLagier/pala-one-firmware)).
- The built-in sleep icon (`SLEEP_ICON` in `pala-one/src/ui/sleep_icon.rs`), default button click timings, padlock badge geometry, LiPo OCV battery curve, and PBT1 packed-book specification are derived from `pala-one-firmware`. Pala One design, branding, documentation, and paid Ko-fi project assets remain copyright © Paul Lagier.
- Bundled `OpenDyslexic` bitmap faces (`pala-one/assets/fonts/`) are licensed under the **SIL Open Font License 1.1** (Copyright Abbie Gonzalez; see [`OpenDyslexic-LICENSE`](pala-one/assets/fonts/OpenDyslexic-LICENSE)).
- Firmware source in this repository is licensed under **GPLv3** — see [`LICENSE`](LICENSE).
