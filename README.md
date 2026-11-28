# Pala One Rust Firmware (`pala-one-rs`)

A minimal, `no_std` Rust firmware for the **Pala One** ESP32-S3 e-reader (Heltec Wireless Paper v1.1 / v1.2), built on `esp-hal`, `embassy`, `embedded-graphics`, and `littlefs2`.

## Why This Exists

The original C++ [`pala-one-firmware`](https://github.com/PaulLagier/pala-one-firmware) packs a huge feature set (BLE companion app, OTA updates, C ELF app loader, 11 runtime languages, etc.) into dual OTA partitions (`0x1D0000` × 2 = **3.625 MB** reserved for firmware).

**`pala-one-rs` takes the opposite approach:** keep only the core e-reader features so the firmware stays tiny, fast, and memory-safe — leaving more flash available for **books**:

| Firmware | App Partition Layout | Binary Size | Book Storage (`spiffs`/LittleFS) |
| :--- | :--- | :--- | :--- |
| `pala-one-firmware` (C++) | Dual OTA (`0x1D0000` × 2 = 3.625 MB) | ~1.5–1.8 MB per slot | 4.31 MB (`0x450000`) |
| `pala-one-rs` (Rust) | Single `factory` (`0x170000` = 1.44 MB) | **~661 KB** (`661,360` B, 43.9%) | **6.50 MB** (`0x680000`, +50% more space) |

> **Note:** `pala-one/partitions.csv` allocates `0x170000` (~1.44 MB) for the `factory` app (leaving >845 KB of headroom for firmware growth) and `0x680000` (**6.50 MB**, starting at `0x180000`) for LittleFS book storage.

---

## Features

- **Distraction-Free Reading**: Smart punctuation normalization, word/hyphen wrapping, 4 font sizes (`8pt`–`14pt`), 3 margin presets, Dark Mode, 180° screen rotation, and persistent reading progress + backward page history.
- **Bookmarks & Reader Menu**: Triple-press in a book to add/remove bookmarks, jump to saved bookmarks, or return to your book list.
- **Web Portal (AP & Station)**:
  - Drag-and-drop `.txt` or `.epub` books (**`.epub` files are converted to `.txt` offline in the browser**).
  - **Lock Screen / Screensaver utility**: Convert any PNG/JPG/WebP (or `sleep.bin`) into a 250×122 1-bit lock screen with Floyd-Steinberg dithering and live preview.
  - Configure home Wi-Fi credentials, view live free LittleFS space, and guard against accidental overwrites (`HTTP 409`).
  - Captive-portal DNS + DHCP in `Pala-One` AP mode (`192.168.71.1`), plus Improv Wi-Fi Serial provisioning over USB.
- **Power Management**: Idle Light Sleep (`~150 ms` + GPIO0 wake) while reading, immediate Deep Sleep on Lock (`LongPress` > 850 ms) with a compact padlock badge, accidental-wake guard, and automatic resume to the last open book.
- **Safe Storage Recovery**: If LittleFS fails to mount, boots into a two-step recovery menu (**Try Again** vs. confirmed **Erase Storage**) instead of silently formatting.

---

## Workspace Layout

- [`pala-one`](pala-one/README.md) — Main ESP32-S3 firmware binary (`esp-rtos` / Embassy async loop, UI, LittleFS2, Wi-Fi/HTTP/DNS/DHCP/Improv).
- [`pala-core`](pala-core/Cargo.toml) — Hardware-independent (`no_std`) codecs, URL/HTTP helpers, bookmarks, and page-history logic with host unit tests.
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
