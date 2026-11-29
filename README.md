# Pala One Rust Firmware (`pala-one-rs`)

A minimal, `no_std` Rust firmware for the **Pala One** ESP32-S3 e-reader (Heltec Wireless Paper v1.1 / v1.2), built on `esp-hal`, `embassy`, `embedded-graphics`, and `littlefs2`.

## Why This Exists

The original C++ [`pala-one-firmware`](https://github.com/PaulLagier/pala-one-firmware) packs a huge feature set (BLE companion app, OTA updates, C ELF app loader, 11 runtime languages, etc.) into dual OTA partitions (`0x1D0000` × 2 = **3.625 MB** reserved for firmware).

**`pala-one-rs` takes the opposite approach:** keep the core reading experience lean, fast, and memory-safe — leaving maximum flash available for **books**:

| Firmware | App Partition Layout | Binary Size | Book Storage (`spiffs`/LittleFS) |
| :--- | :--- | :--- | :--- |
| `pala-one-firmware` (C++) | Dual OTA (`0x1D0000` × 2 = 3.625 MB) | ~1.5–1.8 MB per slot | 4.31 MB (`0x450000`) |
| `pala-one-rs` (Rust) | Single `factory` (`0x170000` = 1.44 MB) | **~784 KB** (`784,032` B, 52.0%) | **6.50 MB** (`0x680000`, +50% raw / ~15+ MB with `.pbt`) |

> **Note:** `pala-one/partitions.csv` allocates `0x170000` (~1.44 MB) for the `factory` app (leaving ~723 KB of headroom) and `0x680000` (**6.50 MB**, starting at `0x180000`) for LittleFS book storage.

---

## Features

- **Minimalist, Customizable Reading**:
  - Smart punctuation normalization, word/hyphen wrapping, and persistent reading progress + backward page history.
  - **Quick Resume & Sorted Library**: `"Continue: <book>"` shortcut at the top of the home menu and alphabetically sorted book list showing per-book `%` progress.
  - **Typography & Display**: 2 font families (**Helvetica** & **OpenDyslexic**), 4 font sizes (`8pt`–`14pt`), adjustable line spacing (`+0px` to `+3px`), **Half Paragraph Gaps**, **Bionic Reading**, 3 margin presets, Dark Mode, 180° screen rotation, and configurable **Auto Full-Refresh** anti-ghosting cadence (`10`/`20`/`50` pages or `Off`).
  - **Status Bar Modes**: **Full** (header + battery + progress bar), **Minimal** (1 px bottom progress line, extra line of text), or **Hidden** (distraction-free full-screen reading).
  - **Compressed `.pbt` Books (PBT1)**: Supports both plain `.txt` and 4 KB zlib-compressed `.pbt` packed text containers (~2.5× more books in the same 6.50 MB flash) with CRC-32 verification and single-block RAM caching.
- **Bookmarks & Reader Menu**: Triple-press in a book to add/remove bookmarks, jump to saved bookmarks, or return to your book list.
- **Web Portal (AP & Station)**:
  - Drag-and-drop `.txt`, `.pbt`, or `.epub` books (**`.epub` files are converted offline in the browser**, with optional one-click **`.pbt` compression** before upload).
  - **In-Book Search, Jump & Export**: Stream any `.txt` or `.pbt` book in the browser, search for a phrase or chapter heading and jump straight to that exact byte offset (or jump by `%`), and download books (`Save`) or export bookmarks (`BM`).
  - **Lock Screen / Screensaver utility**: Convert any PNG/JPG/WebP (or 3904-byte `sleep.bin`) into a 250×122 1-bit lock screen with Floyd-Steinberg dithering and live preview.
  - Configure home Wi-Fi credentials, view live free LittleFS space and per-book `% read`, and guard against accidental overwrites (`HTTP 409`).
  - Captive-portal DNS + DHCP in `Pala-One` AP mode (`192.168.71.1`), button-cancellable Station connection, plus Improv Wi-Fi Serial provisioning over USB.
- **Battery & Power Management**:
  - Calibrated ESP32-S3 ADC (`AdcCalCurve`) with 11-sample trimmed-mean filtering, 20-point LiPo OCV gauge, EMA smoothing, and charging bolt / low-battery `!` indicators.
  - Idle Light Sleep (`150 ms` + GPIO0 wake) while reading, immediate Deep Sleep on Lock (`LongPress` > 850 ms) with a compact padlock badge, accidental-wake guard, optional **Keep Page** sleep view (no screensaver), and automatic resume to the last open book.
- **Safe Storage Recovery**: If LittleFS fails to mount, boots into a two-step recovery menu (**Try Again** vs. confirmed **Erase Storage**) instead of silently formatting.

---

## Workspace Layout

- [`pala-one`](pala-one/README.md) — Main ESP32-S3 firmware binary (`esp-rtos` / Embassy async loop, UI, `BookStream`, LittleFS2, Wi-Fi/HTTP/DNS/DHCP/Improv).
- [`pala-core`](pala-core/Cargo.toml) — Hardware-independent (`no_std`) codecs (`DeviceSettings`, `PBT1` + CRC-32), LiPo OCV battery monitor, URL/HTTP helpers, bookmarks, and page-history logic with host unit tests.
- [`boards/heltec-wireless-paper`](boards/heltec-wireless-paper/Cargo.toml) — Board support and 250×122 e-ink display driver (`HeltecDisplay`).

For a deep dive into how everything works, see [`ARCHITECTURE.md`](ARCHITECTURE.md).

---

## Building, Flashing & Testing

Requires the `esp` Rust toolchain (`xtensa-esp32s3-none-elf`) and `espflash`:

```sh
# Build & flash release firmware
cargo run --release -p pala-one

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
