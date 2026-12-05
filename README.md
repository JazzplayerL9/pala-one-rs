# Pala One Rust Firmware (`pala-one-rs`)

A minimal, `no_std` Rust firmware for the **Pala One** ESP32-S3 e-reader (Heltec Wireless Paper v1.1 / v1.2; `BoardRevision::V1_2` default in `pala-one/src/bin/main.rs`), built on `esp-hal`, `esp-rtos` / `embassy`, `embedded-graphics`, and `littlefs2`.

## Why This Exists

The original C++ [`pala-one-firmware`](https://github.com/PaulLagier/pala-one-firmware) packs a huge feature set (BLE companion app, OTA updates, C ELF app loader, 11 runtime languages, etc.) into dual OTA partitions (`0x1D0000` × 2 = **3.625 MiB** reserved for firmware).

**`pala-one-rs` takes the opposite approach:** keep the core reading experience lean, fast, and memory-safe — leaving maximum flash available for **books**:

| Firmware | App Partition Layout | Binary Size | Book Storage (`spiffs`/LittleFS) |
| :--- | :--- | :--- | :--- |
| `pala-one-firmware` (C++) | Dual OTA (`0x1D0000` × 2 = 3.625 MiB) | ~1.5–1.8 MiB per slot | 4.31 MiB (`0x450000`) |
| `pala-one-rs` (Rust) | Single `factory` (`0x170000` = 1.44 MiB) | **~760 KiB** (`778,512` B, 51.7%) | **6.50 MiB** (`0x680000`, +50% raw / ~15+ MiB with `.pbt`) |

> **Note:** [`pala-one/partitions.csv`](pala-one/partitions.csv) allocates `0x170000` (~1.44 MiB / `1,507,328` B) for the `factory` app (leaving **~712 KiB** / `728,816` B of headroom) and `0x680000` (**6.50 MiB**, starting at `0x180000`) for LittleFS book storage.

---

## Features

- **Minimalist, Fast Reading**:
  - Smart punctuation normalization, word/hyphen wrapping, debounced reading progress flash writes (flushed every 5 page turns, after 5 s idle, on screen exit, or before sleep), and persistent backward page history.
  - **Quick Resume & Sorted Library**: `"Continue: <book>"` shortcut at the top of the home menu and alphabetically sorted book list showing per-book `%` progress.
  - **Buffered Book Streams & Fast Display**: 2 KiB RAM read cache for plain `.txt` books alongside 4 KiB single-block RAM caching + CRC-32 verification for compressed `.pbt` (PBT1) containers (~2.5× more books in 6.50 MiB flash), 10 MHz SPI e-ink transfers, and no-op refresh suppression (`ButtonAction`).
- **Typography & Display Settings**:
  - 2 font families (**Helvetica** & **OpenDyslexic**), 4 font sizes (`8pt`–`14pt`), adjustable line spacing (`+0px` to `+3px`), **Half Paragraph Gaps**, **Bionic Reading**, 3 margin presets (`Narrow`, `Normal`, `Wide`), Dark Mode, 180° screen rotation, Full / Minimal / Hidden status bar modes, configurable **Auto Full-Refresh** (`10`/`20`/`50` pages or `Off`), Sleep Timer (`1`/`2`/`5`/`15`/`30` min or `Never`), and **Sleep View** (`Screensaver` vs. `Keep Page`).
- **Bookmarks, Statistics & About**:
  - Triple-press in a book to add/remove bookmarks, jump to saved bookmarks, or return to your book list.
  - Persisted **Statistics** screen (lifetime pages read & total button presses) and **About** screen (firmware version + gesture cheat sheet).
- **Web Portal (AP & Station)**:
  - Drag-and-drop `.txt`, `.pbt`, or `.epub` books (**`.epub` files are converted offline in the browser**, with optional one-click **`.pbt` compression** before upload).
  - **In-Book Search, Jump & Export**: Stream any `.txt` or `.pbt` book in the browser, search for a phrase or chapter heading and jump straight to that exact byte offset (or jump by `%`), and download books (`Save`) or export bookmarks (`BM`).
  - **Lock Screen / Screensaver Utility**: Convert any PNG/JPG/WebP (or 3904-byte `sleep.bin`) into a 250×122 1-bit lock screen with Floyd-Steinberg dithering and live preview.
  - Configure home Wi-Fi credentials, view live free LittleFS space and per-book `% read`, and guard against accidental overwrites or concurrent deletes/progress jumps during active uploads (`HTTP 409`).
  - Captive-portal DNS + DHCP in `Pala-One` AP mode (`192.168.71.1`), button-cancellable Station connection, automatic 5-minute upload inactivity sleep timeout, plus spec-compliant Improv Wi-Fi Serial provisioning over USB (network scanning and verified-before-save credentials).
- **Battery & Power Management**:
  - Calibrated ESP32-S3 ADC (`AdcCalCurve`) with 11-sample trimmed-mean filtering, 60 s status-bar read cache, 20-point LiPo OCV gauge, EMA smoothing, and charging bolt / low-battery `!` indicators.
  - Adaptive idle Light Sleep (`100 ms`–`5 s` timer + GPIO0 `EXT1` wake) when Wi-Fi is off, immediate Deep Sleep on Lock (`LongPress` > 850 ms) with a compact padlock badge, hold-to-unlock accidental-wake guard (~750–850 ms), optional **Keep Page** sleep view, and automatic resume to the last open book.
- **Safe Storage Recovery**: If LittleFS fails to mount, boots into a two-step recovery menu (**Try Again** vs. confirmed **Erase Storage**) instead of silently formatting.

---

## Controls

Single-button gestures decoded by [`input.rs`](pala-one/src/input.rs) (`14 ms` debounce, `175 ms` inter-click gap, `550 ms` max multi-click sequence, `850 ms` long press):

- **Short Press (1×)**: Next item, next page, or scroll down lists.
- **Double Press (2×)**: Select menu item, toggle setting, go back one page while reading, or reset Wi-Fi to AP mode on the Upload screen.
- **Triple Press (3×)**: Open the Reader Menu (while reading) or return to the Library (saves settings when leaving Settings).
- **Long Press (>850 ms)**: Lock and enter Deep Sleep immediately (hold ~750–850 ms on wake to unlock).
- **Statistics / About**: Any press returns to the Library.

---

## Workspace Layout

- [`pala-one`](pala-one/README.md) — Main ESP32-S3 firmware binary (`esp-rtos` / Embassy async loop, UI, `BookStream`, LittleFS2, Wi-Fi/HTTP/DNS/DHCP/Improv).
- [`pala-core`](pala-core/Cargo.toml) — Hardware-independent (`no_std`) codecs (`DeviceSettings`, `PBT1` + CRC-32), Improv Wi-Fi Serial codec/parser, LiPo OCV battery monitor, URL/HTTP helpers, bookmarks, and page-history logic with host unit tests.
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
