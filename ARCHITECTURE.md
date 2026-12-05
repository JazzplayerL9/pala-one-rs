# Pala One Rust Firmware — Architecture & Feature Guide

This document describes the architecture, hardware abstraction, storage layout, UI state machines, networking stack, power management, and testing strategy of the **Pala One** ESP32-S3 e-reader firmware.

---

## Workspace Structure

| Crate | Purpose | Target |
| :--- | :--- | :--- |
| [`boards/heltec-wireless-paper`](boards/heltec-wireless-paper/Cargo.toml) | Board support & 250×122 e-ink display driver (`HeltecDisplay`) for Heltec Wireless Paper v1.1 / v1.2. | `xtensa-esp32s3-none-elf` |
| [`pala-core`](pala-core/Cargo.toml) | Pure, hardware-independent (`no_std`) codecs (`DeviceSettings`, `PBT1` + CRC-32), Improv Wi-Fi Serial codec/parser (`improv`), `LiPo` OCV battery monitor (`battery`), URL/HTTP helpers, bookmarks, page history, `insertion_sort_by`, and `progress_percent`. | Host (`x86_64`) & ESP32-S3 |
| [`pala-one`](pala-one/Cargo.toml) | Main e-reader firmware binary (`esp-rtos` / Embassy async main loop, `LittleFS2`, `BookStream`, UI, Wi-Fi/HTTP/DNS/DHCP/Improv). | `xtensa-esp32s3-none-elf` |

Release builds in [`Cargo.toml`](Cargo.toml) use `opt-level = 'z'`, `lto = 'fat'`, and `codegen-units = 1`, producing a **780,720-byte** (~762 KiB) image (**51.8%** of the `1,507,328`-byte `factory` app partition in [`pala-one/partitions.csv`](pala-one/partitions.csv)).

---

## 1. Hardware, Display & Battery (`HeltecWirelessPaper`, `HeltecDisplay`)

- **MCU & Memory Safety**: ESP32-S3 running at `CpuClock::max()` with a 200 KiB `esp-alloc` heap, `esp-hal`'s built-in hardware stack-guard monitoring / minimum main-stack link check, and `#![deny(clippy::large_stack_frames)]` in [main.rs](pala-one/src/bin/main.rs).
- **Display**: 250×122 monochrome e-paper panel driven over `SPI2` at **10 MHz** Mode 0 (`HeltecDisplay` in [display.rs](boards/heltec-wireless-paper/src/display.rs)), streaming the 4000-byte framebuffer in **512-byte** bursts. Defaults to `BoardRevision::V1_2` in [main.rs](pala-one/src/bin/main.rs) (selectable as `BoardRevision::V1_1`).
  - **Full vs. Fast Refresh**: `refresh()` performs a full waveform update (used on boot, deep sleep, lock, opening a book, Settings changes/exit, and every `10`/`20`/`50` fast updates when Auto Full-Refresh is enabled); `refresh_fast()` performs partial/fast updates for page turns and menu navigation (and syncs the v1.2 `0x26` previous-frame buffer).
  - **180° Rotation**: `HeltecDisplay::set_rotated(bool)` flips `(x, y)` to `(249 - x, 121 - y)` in `DrawTarget::draw_iter`, rotating all screens, the status bar, and screensavers uniformly.
- **LoRa Radio Cold Sleep**: On boot, [board.rs](boards/heltec-wireless-paper/src/board.rs) resets the onboard SX1262 over `SPI3` (`8 MHz`) and sends `SetSleep` (`0x84 0x00`) so it does not linger in ~1.6 mA standby; during deep sleep, `LPWR::pad_hold` latches `CS` (`GPIO8`) and `NRESET` (`GPIO12`) high.
- **Calibrated Battery Monitoring** ([battery.rs](pala-core/src/battery.rs), [main.rs](pala-one/src/bin/main.rs)):
  - `GPIO19` (`battery_ctrl`) stays high-Z when idle to prevent leakage, is driven `LOW` for 5 ms during measurement, and feeds the 2:1 resistor divider on `GPIO20` (`ADC2`, `Attenuation::_11dB`, `AdcCalCurve`).
  - Discards 2 warmup samples, captures 11 calibrated mV readings, computes `trimmed_mean_mv` * 2 (dropping the 2 lowest and 2 highest samples), and updates `BatteryMonitor` (20-point `LiPo` OCV LUT, EMA smoothing, charging detection at `>= 4230 mV` or `+40 mV` plug jump with hysteresis, and low-battery warning state).
  - Readings are cached for **60 seconds** between status-bar draws to avoid blocking page turns, and periodic ADC2 reads are skipped while Wi-Fi is active (`web_manager.is_none()`).

---

## 2. Single-Button Gesture Decoder & Screen Dispatch (`input.rs`, `ui/mod.rs`)

[`ButtonState`](pala-one/src/input.rs) debounces and classifies the active-low user button (`GPIO0`) into four events:

- **`LongPress`**: Fires immediately once held for **> 850 ms** and clears any pending click count.
- **`ShortPress` / `DoublePress` / `TriplePress`**: `14 ms` debounce window, **175 ms** inter-click silence gap, and **550 ms** max multi-click sequence duration.
- **Light-Sleep Timer Safety**: Before entering light sleep (`SYSTIMER` pauses while asleep), `is_idle()` verifies no press or sequence is pending and `reset_idle_timers()` clears stale edge/release timestamps.
- **Zero-Wasted-Refresh Dispatch** ([ui/mod.rs](pala-one/src/ui/mod.rs)): Each [`Screen`](pala-one/src/ui/mod.rs) returns [`ButtonAction`](pala-one/src/ui/mod.rs) (`None`, `Redraw`, or `Switch(ScreenType)`), preventing unnecessary e-ink refreshes on boundary/no-op presses.

---

## 3. Storage Layout, `BookStream` & Safe Recovery (`storage.rs`, `book_stream.rs`, `storage_recovery.rs`)

- **Partition**: `6.50 MiB` (`0x680000`) `LittleFS2` volume inside the `spiffs` partition starting at flash offset `0x180000` (`4096`-byte erase blocks, `128`-byte read/write, `512`-byte cache, `128`-byte lookahead). [`PalaStorage`](pala-one/src/storage.rs) calls `NorFlash` / `ReadNorFlash` directly so LittleFS writes program flash without redundant sector erases. App partition `factory` is `0x170000` (`1.44 MiB` / `1,507,328` bytes).
- **Buffered Book Access (`BookStream`)**: [book_stream.rs](pala-one/src/book_stream.rs) unifies random-access reads across plain `.txt` and packed `.pbt` (`PBT1`) books—maintaining a **2 KiB RAM read cache** for `.txt` files and a **4 KiB single-block decoded RAM cache** with IEEE CRC-32 verification for `.pbt` containers ([pbt.rs](pala-core/src/pbt.rs)).
- **Safe Mount Recovery**: If `Filesystem::mount` fails at boot, [main.rs](pala-one/src/bin/main.rs) enters [`StorageRecoveryScreen`](pala-one/src/ui/storage_recovery.rs) instead of auto-formatting:
  - **Try Again** retries mounting without touching flash.
  - **Erase Storage** requires a two-step confirmation (**Cancel** / **Erase Everything** + `LongPress`), re-checks `mount` one final time, and only then formats LittleFS.
- **Files on Flash** ([settings.rs](pala-one/src/settings.rs)):
  - `/<book>.txt` & `/<book>.pbt`: Uploaded plain-text and `PBT1`-compressed books.
  - `/.<book>.p`: Current reading byte offset (ASCII decimal).
  - `/.<book>.h`: Persistent backward page-turn history (up to 64 little-endian `u32` offsets via [`pala_core::page_history`](pala-core/src/page_history.rs)).
  - `/.<book>.bm`: Bookmarks (`offset\tlabel\n` lines via [`pala_core::bookmarks`](pala-core/src/bookmarks.rs)).
  - `/.settings`: **13-byte** binary [`DeviceSettings`](pala-core/src/settings_codec.rs) (`font_size`, `sleep_timeout`, `dark_mode`, `margins`, `is_locked`, `rotate_180`, `status_bar_mode`, `line_spacing`, `half_para_gaps`, `bionic_reading`, `font_family`, `keep_page_on_sleep`, `full_refresh_every`; backward-compatible with shorter 4..12-byte payloads).
  - `/.statistics`: 32-byte binary [`Statistics`](pala-one/src/statistics.rs) (`pages_read`, `button_presses`, streaks, sessions).
  - `/.last_book`: Last opened book shown as `"Continue: <book>"` in the Library menu.
  - `/.wake_book`: Currently active book across deep sleep / USB resets, cleared on intentional exit from the reader.
  - `/.wifi_ssid` & `/.wifi_pass`: Saved Station Wi-Fi credentials.
  - `/sleep.bin`: Optional custom 250×122 1-bit screensaver (3904 bytes).

---

## 4. Reading Engine, Typography, Bookmarks & Reader Menu (`ui/reader.rs`, `ui/fonts.rs`, `ui/statusbar.rs`)

[`ReaderScreen`](pala-one/src/ui/reader.rs) reads UTF-8 text from `BookStream` into a reusable **1024-byte** chunk buffer (`text_buf`):

- **Typography & Layout**:
  - Smart punctuation normalization, incremental O(N) word/hyphen wrapping, Helvetica and bundled `OpenDyslexic` bitmap faces (`8pt`–`14pt`), configurable line spacing (`+0px`–`+3px`), **Half Paragraph Gaps**, single-pass **Bionic Reading** ([fonts.rs](pala-one/src/ui/fonts.rs)), and 3 margins (`Narrow` = 2 px, `Normal` = 8 px, `Wide` = 16 px).
- **Status Bar & Progress**:
  - Three status bar modes (`Full` top bar + 4 px bottom bar, `Minimal` 1 px bottom progress line, or `Hidden`).
  - Zero-allocation [`StatusBar::draw`](pala-one/src/ui/statusbar.rs) formats battery `%` on the stack and uses a fast path for non-truncated titles.
  - Top-right 6×10 bookmark ribbon indicator when `page_offset` matches a saved bookmark.
- **Debounced Persistence & Controls**:
  - Progress (`/.<book>.p`) and page history (`/.<book>.h`) flush every **5 page turns**, after **5 s idle**, on opening the Reader Menu, on bookmark jumps, on exiting the book, or before sleep.
  - `ShortPress`: Next page (pushes current offset to `page_history`, increments `pages_read` and persists `Statistics` every 10 pages).
  - `DoublePress`: Previous page (pops from `page_history`, or estimates a word-aligned step back via `step_back_without_history` after a Web jump).
  - `TriplePress`: Opens the 4-item **Reader Menu** overlay (`Resume`, `Bookmark Page` / `Remove Bookmark`, `Bookmarks (N)`, `Back to Books`) and the scrollable **Bookmarks** picker overlay.

---

## 5. Wi-Fi Upload Mode, Captive Portal & Improv Serial (`web/`)

Entering **Upload** starts [`WebManager`](pala-one/src/web/mod.rs):

1. **Station vs. AP Fallback**:
   - Draws the pre-Wi-Fi Upload screen and waits `150 ms` for rail settle before radio startup, clears `wifi_force_pd` after light sleep, caps TX power to `11 dBm`, disables the unused USB PHY (`ESP_PHY_CONFIG_PHY_ENABLE_USB=false`), caps `ControllerConfig` dynamic buffers (`dynamic_rx_buf_num = 16`, `dynamic_tx_buf_num = 16`), uses an 8-slot Wi-Fi event queue, and scans all channels sorted by RSSI (`failure_retry_cnt = 3`). If `.wifi_ssid` exists, `connect_station` attempts association (`16 s` cooperative timeout, retrying only on `WifiError::Disconnected`) and DHCPv4 (`20 s` non-blocking timeout with immediate `"Link lost"` fallback) while watching GPIO0 for cancel; on failure, timeout, or `DoublePress` in [`UploadScreen`](pala-one/src/ui/upload.rs), it falls back to **AP mode** (`Pala-One` at `192.168.71.1`). On exit, `WebManager::shutdown()` drains RX queues, disconnects cleanly, drops the controller, and yields so `esp-rtos` reclaims Wi-Fi task stacks.
2. **AP Services**:
   - **DHCP Server** ([dhcp.rs](pala-one/src/web/dhcp.rs)): UDP port 67, assigns `192.168.71.2`.
   - **Captive-Portal DNS** ([dns.rs](pala-one/src/web/dns.rs)): UDP port 53, resolves all queries to `192.168.71.1` (60s TTL).
3. **Multi-Socket HTTP Server** ([http.rs](pala-one/src/web/http.rs)) & Portal ([index.html](pala-one/src/web/index.html)):
   - Manages a **3-socket TCP pool** (8 KiB RX / 4 KiB TX per socket, `10 s` idle/header and `30 s` transfer timeouts) so concurrent browser requests do not stall.
   - `GET /`: Streams `index.html` with the sorted LittleFS book list, per-book `%`, and live free space. Client-side JS supports offline `.epub` -> `.txt` conversion, optional `.pbt` zlib compression, `Save` download, `BM` export, **Find & Jump**, and a 250×122 Floyd-Steinberg Lock Screen / Screensaver utility.
   - `GET /favicon.ico`: Returns `204 No Content`.
   - `GET /book-text?file=...`: Streams decoded UTF-8 book text (`.txt` or `.pbt`) for in-browser search.
   - `GET /bookmarks?file=...`: Exports saved bookmarks (`offset`, `percent`, `label`) as JSON.
   - `POST /upload?file=...`: Sanitizes flat filenames, rejects existing files unless `&overwrite=1` (`409 Conflict`), checks free space (`507 Insufficient Storage`), streams through an **8 KiB** RAM buffer, and validates `.pbt` headers + block CRC-32s incrementally (4 blocks per poll via a reusable [`PbtDecoder`](pala-core/src/pbt.rs); `400 Bad Request` on invalid `.pbt`).
   - `POST /progress?file=...&pct=...` (or `&offset=...`): Rejects while that file is actively uploading (`409 Conflict`), otherwise snaps to a UTF-8/word boundary and clears stale backward history.
   - `POST /del?file=...`: Rejects while that file is actively uploading (`409 Conflict`), deletes the file plus sidecars (`.p`, `.h`, `.bm`), and clears matching `.last_book`/`.wake_book` markers.
   - `POST /wifi?ssid=...&pass=...`: Saves Station Wi-Fi credentials to LittleFS.
4. **Improv Wi-Fi Serial** ([`pala_core::improv`](pala-core/src/improv.rs), [web/mod.rs](pala-one/src/web/mod.rs)):
   - Drains `UART0` bytes into `ImprovParser` with newline-framed (`0x0A`) packets for USB-serial provisioning (`CMD_GET_CURRENT_STATE`, `CMD_GET_DEVICE_INFO`, Station + AP network scanning via `CMD_GET_WIFI_NETWORKS`, and verified-before-save `CMD_WIFI_SETTINGS` that writes credentials to flash only after DHCP succeeds).

---

## 6. Power Management, Light Sleep & Deep Sleep (`main.rs`, `board.rs`)

- **Adaptive Loop & Light Sleep**:
  - When Wi-Fi is active: `embassy_futures::yield_now()` while busy, `2 ms` timer while idle.
  - During active button holds/multi-click sequences: `5 ms` timer.
  - When idle with Wi-Fi off: enters `rtc.sleep_light` with GPIO0 `Ext1` (`WakeupLevel::Low`) and an adaptive **`100 ms`–`5 s`** timer bounded by any pending 5 s reader progress flush and sleep timeout.
- **Upload Inactivity Timeout**: HTTP traffic resets `last_activity_us` via `WebManager::take_activity()`. Upload mode sleeps after **5 minutes** of inactivity (or `sleep_timeout` if shorter).
- **Deep Sleep & Accidental-Wake Guard**:
  - Flushes pending settings and reader progress, saves `Statistics`, renders either the current reading page (when `keep_page_on_sleep` is enabled and no overlay is open) or `/sleep.bin` / `SLEEP_ICON` plus a 15×13 padlock badge when locked, runs `board.prepare_for_sleep()` (display sleep, `Vext` off, SX1262 pad hold, RTC pad isolation), and enters `rtc.sleep_deep` with `Ext1` wakeup on GPIO0 (`WakeupLevel::Low`).
  - When waking while `is_locked` is set, [main.rs](pala-one/src/bin/main.rs) requires holding the button (~600 ms continuous boot hold or a `LongPress`) before unlocking, returning immediately to deep sleep on brief accidental presses, and uses `ignore_until_release` so the unlock hold does not emit a stray click.

---

## 7. Building, Flashing & Testing

- **Host Unit Tests (`pala-core`)**:
  ```sh
  RUSTUP_TOOLCHAIN=stable RUSTFLAGS="" cargo test -p pala-core --target x86_64-unknown-linux-gnu
  ```
- **Workspace Lints**:
  ```sh
  cargo clippy --workspace -- -D warnings
  ```
- **Firmware Build & Flash (`pala-one`)** (requires `esp` toolchain via `espup` and `espflash`):
  ```sh
  # Build, flash, and monitor
  cargo run --release -p pala-one

  # Or build and flash without opening the monitor
  cargo build --release -p pala-one
  espflash flash --partition-table pala-one/partitions.csv target/xtensa-esp32s3-none-elf/release/pala-one
  ```

---

## 8. Credits & License

- Built for the **Pala One** e-reader project created by **Paul Lagier** ([`pala-one-firmware`](https://github.com/PaulLagier/pala-one-firmware)).
- The built-in `SLEEP_ICON` bitmap ([sleep_icon.rs](pala-one/src/ui/sleep_icon.rs)), default button click timings, padlock badge geometry, `LiPo` OCV battery curve, and `PBT1` packed-book specification derive from `pala-one-firmware` (design & branding copyright © Paul Lagier).
- Bundled `OpenDyslexic` bitmap faces ([`pala-one/assets/fonts/`](pala-one/assets/fonts/OpenDyslexic-LICENSE)) are licensed under the **SIL Open Font License 1.1** (Copyright Abbie Gonzalez).
- Firmware source in this repository is licensed under **GPLv3** — see [`LICENSE`](LICENSE).
