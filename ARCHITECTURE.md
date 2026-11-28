# Pala One Rust Firmware — Architecture & Feature Guide

This document describes the architecture, hardware abstraction, storage layout, UI state machines, networking stack, and testing strategy of the **Pala One** ESP32-S3 e-reader firmware.

---

## Workspace Structure

| Crate | Purpose | Target |
| :--- | :--- | :--- |
| [`boards/heltec-wireless-paper`](boards/heltec-wireless-paper/Cargo.toml) | Board support & 250×122 e-ink display driver (`HeltecDisplay`) for Heltec Wireless Paper v1.1 / v1.2. | `xtensa-esp32s3-none-elf` |
| [`pala-core`](pala-core/Cargo.toml) | Pure, hardware-independent (`no_std`) codecs, URL/HTTP parsers, bookmark & page-history logic. | Host (`x86_64`) & ESP32-S3 |
| [`pala-one`](pala-one/Cargo.toml) | Main e-reader firmware binary (`esp-rtos` / Embassy async main loop, LittleFS2, UI, Wi-Fi/HTTP/DNS/DHCP/Improv). | `xtensa-esp32s3-none-elf` |

---

## 1. Hardware & Display (`HeltecDisplay`)

- **MCU**: ESP32-S3 running at max CPU clock (`CpuClock::max()`) with a 200 KB `esp-alloc` heap.
- **Display**: 250×122 monochrome e-paper panel driven over SPI via `HeltecDisplay` ([display.rs](boards/heltec-wireless-paper/src/display.rs)).
  - **Full vs. Fast Refresh**: `refresh()` performs a full waveform update (used on boot, sleep, lock, and settings changes); `refresh_fast()` performs partial/fast updates for page turns and menu navigation.
  - **180° Rotation**: `HeltecDisplay::set_rotated(bool)` flips `(x, y)` to `(249 - x, 121 - y)` in `DrawTarget::draw_iter`, rotating all screens, the status bar, and screensavers uniformly.
- **Battery Monitoring**: ADC2 reads the battery voltage divider (`Attenuation::_11dB`), mapped linearly from raw ADC `2300..3000` to `0..100%` via `read_battery_percent` in [main.rs](pala-one/src/bin/main.rs).

---

## 2. Single-Button Gesture Decoder (`input.rs`)

[`ButtonState`](pala-one/src/input.rs) debounces and classifies the active-low user button into four events:

- **`LongPress`**: Fires immediately once held for **> 800 ms**. Cancels any pending multi-click count.
- **`ShortPress` / `DoublePress` / `TriplePress`**: Counted on each press within a **400 ms** inter-click window after release. Once 400 ms elapses without another press, the corresponding event is emitted.

---

## 3. Storage Layout & Safe Recovery (`storage.rs`, `storage_recovery.rs`)

- **Partition**: 6.50 MB LittleFS2 volume starting at flash offset `0x180000` (`4096`-byte erase blocks, `128`-byte read/write, `512`-byte cache, `128`-byte lookahead). App partition `factory` is `0x170000` (1.44 MB).
- **Safe Mount Recovery**: If `Filesystem::mount` fails at boot, [main.rs](pala-one/src/bin/main.rs) enters [`StorageRecoveryScreen`](pala-one/src/ui/storage_recovery.rs) instead of auto-formatting:
  - **Try Again** retries mounting without touching flash.
  - **Erase Storage** requires a two-step confirmation (**Cancel** / **Erase Everything** + `LongPress`), re-checks `mount` one final time, and only then formats LittleFS.
- **Files on Flash**:
  - `/<book>.txt`: Uploaded plain-text books.
  - `/.<book>.p`: Current reading byte offset (ASCII decimal).
  - `/.<book>.h`: Persistent backward page-turn history (up to 64 little-endian `u32` offsets via [`pala_core::page_history`](pala-core/src/page_history.rs)).
  - `/.<book>.bm`: Bookmarks (`offset\tlabel\n` lines via [`pala_core::bookmarks`](pala-core/src/bookmarks.rs)).
  - `/.settings`: 6-byte binary [`DeviceSettings`](pala-core/src/settings_codec.rs) (`font_size`, `sleep_timeout`, `dark_mode`, `margins`, `is_locked`, `rotate_180`; backward-compatible with 4/5-byte payloads).
  - `/.statistics`: 32-byte binary [`Statistics`](pala-one/src/statistics.rs) (`pages_read`, `button_presses`, streaks, sessions).
  - `/.wifi_ssid` & `/.wifi_pass`: Saved Station Wi-Fi credentials.
  - `/sleep.bin`: Optional custom 250×122 1-bit screensaver (3904 bytes).

---

## 4. Reading Engine, Bookmarks & Reader Menu (`ui/reader.rs`)

[`ReaderScreen`](pala-one/src/ui/reader.rs) streams 512-byte UTF-8 chunks from the current `page_offset`:

- **Smart Punctuation & Wrapping**: Normalizes curly quotes, dashes, and ellipses to ASCII equivalents, and wraps lines on whitespace and hyphens within the configured margin (`Narrow` = 2px, `Normal` = 8px, `Wide` = 16px) and font size (`8pt`, `10pt`, `12pt`, `14pt`).
- **Progress & Bookmarks**:
  - Bottom 4px progress bar proportional to `page_offset / file_size`.
  - Top-right bookmark ribbon when the current `page_offset` is bookmarked.
- **Controls**:
  - `ShortPress`: Next page (pushes current offset to persistent `page_history`, increments `pages_read`).
  - `DoublePress`: Previous page (pops from persistent `page_history`).
  - `TriplePress`: Opens the **Reader Menu** (`Resume`, `Bookmark Page` / `Remove Bookmark`, `Bookmarks (N)`, `Back to Books`, `Library`).

---

## 5. Wi-Fi Upload Mode, Captive Portal & Improv Serial (`web/`)

Entering **Upload** starts [`WebManager`](pala-one/src/web/mod.rs):

1. **Station vs. AP Fallback**:
   - If `.wifi_ssid` exists, `setup_station` attempts Wi-Fi association with a **15-second** `embassy_futures::select` timeout, then polls DHCPv4 with a **20-second** non-blocking timeout.
   - If association or DHCP times out (or on `DoublePress` in [`UploadScreen`](pala-one/src/ui/upload.rs)), it cleanly falls back to **AP mode** (`Pala-One` at `192.168.71.1`).
2. **AP Services**:
   - **DHCP Server** ([dhcp.rs](pala-one/src/web/dhcp.rs)): UDP port 67, assigns `192.168.71.2`.
   - **Captive-Portal DNS** ([dns.rs](pala-one/src/web/dns.rs)): UDP port 53, answers all queries with `192.168.71.1` (60s TTL).
3. **Multi-Socket HTTP Server** ([http.rs](pala-one/src/web/http.rs)):
   - Uses a **3-socket TCP pool** (16 KB RX / 4 KB TX per socket) so concurrent browser requests (`/favicon.ico`, speculative connections) do not stall.
   - `GET /`: Streams [index.html](pala-one/src/web/index.html) with the live LittleFS book list and actual `available_blocks()` free space. Dropping `.epub` files converts them client-side (offline ZIP + `DecompressionStream('deflate-raw')` + OPF spine/HTML extraction) to `.txt` before uploading.
   - `POST /upload?file=...`: Sanitizes filenames, rejects collisions with **`409 Conflict`** (unless `&overwrite=1`), checks free space (**`507 Insufficient Storage`**), and streams uploads via an 8 KB RAM buffer.
   - `POST /del?file=...`: Deletes a file from LittleFS.
   - `POST /wifi?ssid=...&pass=...`: Saves Station Wi-Fi credentials from the browser UI.
4. **Improv Wi-Fi Serial** ([web/mod.rs](pala-one/src/web/mod.rs)):
   - Drains `UART0` bytes into `ImprovParser` for USB-serial provisioning (`CMD_GET_CURRENT_STATE`, `CMD_GET_DEVICE_INFO`, `CMD_WIFI_SETTINGS`, `CMD_GET_WIFI_NETWORKS`).

---

## 6. Power Management & Deep Sleep (`main.rs`)

- **Async Yield**: The main loop yields via `embassy_time::Timer::after` (2 ms when Wi-Fi is active, 10 ms when idle) instead of busy-waiting.
- **Upload Inactivity Timeout**: HTTP traffic resets `last_activity_time` via `WebManager::take_activity()`. Upload mode sleeps after **5 minutes** of inactivity (or `sleep_timeout` if shorter) so an idle radio cannot drain the battery.
- **Deep Sleep**: Draws `/sleep.bin` (or built-in `SLEEP_ICON`), saves `Statistics`, powers down `vext`/LoRa/display pins, and enters `rtc.sleep_deep` with `Ext1WakeupSource` on GPIO0 (`WakeupLevel::Low`).

---

## 7. Building & Testing

- **Host Unit Tests (`pala-core`)**:
  ```sh
  RUSTUP_TOOLCHAIN=stable RUSTFLAGS="" cargo test -p pala-core --target x86_64-unknown-linux-gnu
  ```
- **Firmware Build & Flash (`pala-one`)** (requires `esp` toolchain; if `direnv` hasn't loaded `.envrc`, run `direnv allow` or `source .envrc`):
  ```sh
  cargo check -p pala-one
  cargo run --release -p pala-one
  ```

---

## 8. Credits & Attribution

- Inspired by and compatible with the **Pala One** hardware & UX by **Paul Lagier** ([pala-one-firmware](https://github.com/PaulLagier/pala-one-firmware)).
- The built-in `SLEEP_ICON` bitmap ([sleep_icon.rs](pala-one/src/ui/sleep_icon.rs)) originates from `pala_one_sleep_black_icon_v4.h` in `pala-one-firmware` (design & branding copyright © Paul Lagier).
- Default button timing constants in [input.rs](pala-one/src/input.rs) (`14 ms` debounce, `175 ms` gap, `550 ms` sequence, `850 ms` long press) and the 15×13 padlock badge layout in [main.rs](pala-one/src/bin/main.rs) follow `pala-one-firmware`.
