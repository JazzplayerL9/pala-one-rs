# Pala One Rust Firmware — Architecture & Feature Guide

This document describes the architecture, hardware abstraction, storage layout, UI state machines, networking stack, power management, and testing strategy of the **Pala One** ESP32-S3 e-reader firmware.

---

## Workspace Structure

| Crate | Purpose | Target |
| :--- | :--- | :--- |
| [`boards/heltec-wireless-paper`](boards/heltec-wireless-paper/Cargo.toml) | Board support & 250×122 e-ink display driver (`HeltecDisplay`) for Heltec Wireless Paper v1.1 / v1.2. | `xtensa-esp32s3-none-elf` |
| [`pala-core`](pala-core/Cargo.toml) | Pure, hardware-independent (`no_std`) codecs (`DeviceSettings`, `PBT1` + CRC-32, `PC01` [`page_cache`](pala-core/src/page_cache.rs), [`toc`](pala-core/src/toc.rs)), Unicode typography filter ([`text_util`](pala-core/src/text_util.rs)), timestamped [`ButtonClassifier`](pala-core/src/input.rs), mDNS responder ([`mdns`](pala-core/src/mdns.rs)), Improv Wi-Fi Serial codec/parser (`improv`), `LiPo` OCV battery monitor (`battery`), URL/HTTP/JSON helpers, bookmarks, `insertion_sort_by`, and `progress_percent` (`57` host tests). | Host (`x86_64`) & ESP32-S3 |
| [`pala-one`](pala-one/Cargo.toml) | Main e-reader firmware binary (`esp-rtos` / Embassy async main loop, dynamic `80/240 MHz` scaling in [`power.rs`](pala-one/src/power.rs), `LittleFS2`, `BookStream`, UI, Wi-Fi/HTTP/mDNS/DNS/DHCP/Improv). | `xtensa-esp32s3-none-elf` |

Release builds in [`Cargo.toml`](Cargo.toml) use `opt-level = 'z'`, `lto = 'fat'`, and `codegen-units = 1`, producing an **~839 KiB** (`858,736`-byte) image (**56.97%** of the `1,507,328`-byte `factory` app partition in [`pala-one/partitions.csv`](pala-one/partitions.csv)).

---

## 1. Hardware, Display & Battery (`HeltecWirelessPaper`, `HeltecDisplay`)

- **MCU, Clock Scaling & Memory Safety**: ESP32-S3 boots at `CpuClock::max()` (`240 MHz` on the `480 MHz` PLL, `APB_CLK = 80 MHz`) with a 200 KiB `esp-alloc` heap, hardware stack-guard monitoring, and `#![deny(clippy::large_stack_frames)]` in [main.rs](pala-one/src/bin/main.rs). After init, [power.rs](pala-one/src/power.rs) drops to **`80 MHz`** for reading/idle and e-ink busy waits while RAII [`CpuBurst`](pala-one/src/power.rs) briefly raises the clock to **`240 MHz`** for page layout, `.pbt` prefetch, and active Wi-Fi/Upload sessions.
- **Display**: 250×122 monochrome e-paper panel driven over `SPI2` at **10 MHz** Mode 0 (`HeltecDisplay` in [display.rs](boards/heltec-wireless-paper/src/display.rs)), streaming the 4000-byte framebuffer in **512-byte** bursts. Defaults to `BoardRevision::V1_2` in [main.rs](pala-one/src/bin/main.rs) (selectable as `BoardRevision::V1_1`).
  - **Full vs. Fast Refresh & Warm-Wake Sync**: `refresh()` performs a full waveform update (used on cold boot, deep sleep, lock, opening/exiting a book, Reader Menu / Bookmarks open/close, Settings changes/exit, and every `10`/`20`/`50` fast updates when Auto Full-Refresh is enabled); `refresh_fast()` performs partial/fast updates for page turns and menu navigation (and syncs the v1.2 `0x26` previous-frame buffer). `sync_previous_frame()` writes `self.buffer` into the controller's previous-frame RAM without flashing the panel on **Keep Page** deep-sleep wake.
  - **180° Rotation**: `HeltecDisplay::set_rotated(bool)` flips `(x, y)` to `(249 - x, 121 - y)` in `DrawTarget::draw_iter`, rotating all screens, the status bar, and screensavers uniformly.
- **LoRa Radio Cold Sleep**: On boot, [board.rs](boards/heltec-wireless-paper/src/board.rs) resets the onboard SX1262 over `SPI3` (`8 MHz`) and sends `SetSleep` (`0x84 0x00`) so it does not linger in ~1.6 mA standby; during deep sleep, `LPWR::pad_hold` latches `CS` (`GPIO8`) and `NRESET` (`GPIO12`) high.
- **Calibrated Battery Monitoring** ([battery.rs](pala-core/src/battery.rs), [main.rs](pala-one/src/bin/main.rs)):
  - `GPIO19` (`battery_ctrl`) stays high-Z when idle to prevent leakage, is driven `LOW` for 5 ms during measurement, and feeds the 2:1 resistor divider on `GPIO20` (`ADC2`, `Attenuation::_11dB`, `AdcCalCurve`).
  - Discards 2 warmup samples, captures 11 calibrated mV readings, computes `trimmed_mean_mv` * 2 (dropping the 2 lowest and 2 highest samples), and updates `BatteryMonitor` (20-point `LiPo` OCV LUT, EMA smoothing, charging detection at `>= 4230 mV` or `+40 mV` plug jump with hysteresis, and low-battery warning state). Before sampling, `restore_adc2_for_battery()` restores `SENS`/`APB_SARADC` registers clobbered by Wi-Fi PHY and `read_adc_oneshot_timeout()` bounds each conversion to `20 ms`.
  - Readings are cached for **60 seconds** between status-bar draws to avoid blocking page turns, and periodic ADC2 reads are skipped while Wi-Fi is active (`web_manager.is_none()`).

---

## 2. Interrupt-Driven Gesture Decoder & Screen Dispatch (`input.rs`, `ui/mod.rs`)

[pala-one/src/input.rs](pala-one/src/input.rs) attaches an early-boot `GPIO0` `AnyEdge` ISR (even before the 150 ms `Vext`/display init) that timestamps electrical edges into a **64-slot ring buffer** (`overflow > 10` recovery) so rapid clicks occurring during e-ink redraws are never dropped or merged. [`ButtonState`](pala-one/src/input.rs) drains queued edges into [`pala_core::input::ButtonClassifier`](pala-core/src/input.rs):

- **`LongPress`**: Fires immediately once held for **> 850 ms** and clears any pending click count.
- **`ShortPress` / `DoublePress` / `TriplePress`**: `14 ms` debounce window, **175 ms** inter-click silence gap, and **550 ms** max multi-click sequence duration (`TriplePress` commits immediately on 3rd release), plus `discard_wake_press()` to suppress only an already-held boot/wake hold without dropping subsequent clicks.
- **Zero-Wasted-Refresh Dispatch** ([ui/mod.rs](pala-one/src/ui/mod.rs)): Each [`Screen`](pala-one/src/ui/mod.rs) returns [`ButtonAction`](pala-one/src/ui/mod.rs) (`None`, `Redraw`, `FullRedraw`, or `Switch(ScreenType)`), preventing wasted refreshes while forcing clean full refreshes around overlays and screen transitions.

---

## 3. Storage Layout, `BookStream` & Safe Recovery (`storage.rs`, `book_stream.rs`, `storage_recovery.rs`)

- **Partition**: `6.50 MiB` (`0x680000`) `LittleFS2` volume inside the `spiffs` partition starting at flash offset `0x180000` (`4096`-byte erase blocks, `128`-byte read/write, `512`-byte cache, `128`-byte lookahead). [`PalaStorage`](pala-one/src/storage.rs) calls `NorFlash` / `ReadNorFlash` directly so LittleFS writes program flash without redundant sector erases, while shared `read_all` / `write_truncate` helpers handle file I/O across settings, stats, caches, and HTTP endpoints. App partition `factory` is `0x170000` (`1.44 MiB` / `1,507,328` bytes).
- **Buffered Book Access (`BookStream`)**: [book_stream.rs](pala-one/src/book_stream.rs) unifies random-access reads across plain `.txt` and packed `.pbt` (`PBT1`) books with a **2-slot LRU chunk cache** (`2 KiB` per `.txt` chunk or `4 KiB` decoded block with IEEE CRC-32 verification per `.pbt` block via [`pbt.rs`](pala-core/src/pbt.rs)) plus idle next-page prefetch (`prefetch_at()`).
- **Safe Mount Recovery**: If `Filesystem::mount` fails at boot, [main.rs](pala-one/src/bin/main.rs) enters [`StorageRecoveryScreen`](pala-one/src/ui/storage_recovery.rs) instead of auto-formatting:
  - **Try Again** retries mounting without touching flash.
  - **Erase Storage** requires a two-step confirmation (**Cancel** / **Erase Everything** + `LongPress`), re-checks `mount` one final time, and only then formats LittleFS.
- **Files on Flash** ([settings.rs](pala-one/src/settings.rs)):
  - `/<book>.txt` & `/<book>.pbt`: Uploaded plain-text and `PBT1`-compressed books.
  - `/.<book>.p`: Current reading byte offset (ASCII decimal).
  - `/.<book>.pc`: Layout-stamped, CRC-32 verified `PC01` per-book page offset table ([`pala_core::page_cache`](pala-core/src/page_cache.rs)) for deterministic page numbers and exact backward paging.
  - `/.<book>.toc`: Table-of-contents chapter sidecar (`offset\ttitle\n` via [`pala_core::toc`](pala-core/src/toc.rs)).
  - `/.<book>.bm`: Bookmarks (`offset\tlabel\n` lines via [`pala_core::bookmarks`](pala-core/src/bookmarks.rs)).
  - `/.settings`: **15-byte** binary [`DeviceSettings`](pala-core/src/settings_codec.rs) (`font_size`, `sleep_timeout`, `dark_mode`, `margins`, `is_locked`, `rotate_180`, `status_bar_mode`, `line_spacing`, `half_para_gaps`, `bionic_reading`, `font_family`, `keep_page_on_sleep`, `full_refresh_every`, `para_indent`, `justify`; backward-compatible with shorter 4..14-byte payloads).
  - `/.statistics`: 32-byte binary [`Statistics`](pala-one/src/statistics.rs) (`pages_read`, `button_presses`, streaks, sessions).
  - `/.last_book`: Last opened book shown as `"Continue: <book>"` in the Library menu.
  - `/.wake_book`: Single-shot deep-sleep resume marker written only before intentional deep sleep and cleared immediately on boot restore (`take_wake_book()`).
  - `/.wifi_ssid` & `/.wifi_pass`: Saved Station Wi-Fi credentials.
  - `/sleep.bin`: Optional custom 250×122 1-bit screensaver (3904 bytes).

---

## 4. Reading Engine, Typography, Bookmarks & Reader Menu (`ui/reader/`, `ui/fonts.rs`, `ui/statusbar.rs`)

[`ReaderScreen`](pala-one/src/ui/reader/mod.rs) and [`reader/layout.rs`](pala-one/src/ui/reader/layout.rs) read UTF-8 text from `BookStream` into a reusable **1024-byte** chunk buffer (`text_buf`) and share a single `layout_page(...)` implementation for both measurement and drawing:

- **Typography & Deterministic Layout**:
  - Zero-width/BOM filtering (`is_ignorable_char`), extended Unicode punctuation/whitespace normalization (`map_reader_char`), optional `12 px` **Paragraph Indent** (`para_indent`), optional full **Justify Text** (`justify`, stretching wrapped multi-word lines with `<= 1/3` width slack without shifting `PC01` boundaries), incremental O(N) word/hyphen wrapping, Helvetica and bundled `OpenDyslexic` bitmap faces (`8pt`–`14pt`), configurable line spacing (`+0px`–`+3px`), **Half Paragraph Gaps**, single-pass **Bionic Reading** ([fonts.rs](pala-one/src/ui/fonts.rs)), and 3 margins (`Narrow` = 2 px, `Normal` = 8 px, `Wide` = 16 px).
  - [`PageOffsetTable`](pala-core/src/page_cache.rs) maintains up to `4096` exact page offsets per window (sliding cleanly for arbitrary book lengths) and caches them in `/.<book>.pc` stamped with `PageCacheLayout` + `file_size` + CRC-32; layout changes or cold offset jumps re-index cleanly (showing `"Indexing pages..."` when scanning >200 pages), and **Index Book** / `index_entire_book()` + `scan_book_toc()` support on-demand full pagination and chapter heading detection (`Chapter`/`Part`/`Act`/Roman numerals).
- **Status Bar & Progress**:
  - Three status bar modes (`Full` bottom bar + exact `N` or `N/Total` 1-based page number, `Minimal` 2 px bottom progress bar, or `Hidden`).
  - Zero-allocation [`StatusBar::draw`](pala-one/src/ui/statusbar.rs) formats battery `%` on the stack and uses a fast path for non-truncated titles.
  - Top-right 6×10 bookmark ribbon indicator when `page_offset` matches a saved bookmark.
- **Deferred Persistence & Controls**:
  - Fast `/.<book>.p` checkpoints flush post-redraw every **5 page turns**; full `/.<book>.pc` caches and progress flush after **5 s idle**, on opening the Reader Menu, on bookmark jumps, on exiting the book, or before deep sleep. `Statistics` flushes asynchronously after redraw rather than stalling page turns.
  - `ShortPress`: Next page (uses `PageOffsetTable` or appends next boundary, bumps `pages_read`).
  - `DoublePress`: Exact previous page via `PageOffsetTable` (even across >4096-page sliding windows or after Web/Bookmark jumps).
  - `TriplePress`: Opens the scrolling **Reader Menu** overlay (`Resume`, `Bookmark Page` / `Remove Bookmark`, `Bookmarks (N)`, optional `Chapters (N)` / `Scan Chapters`, `Jump +10%`, `Jump -10%`, optional `Index Book`, `Back to Books`, plus `Page N [/ Total] (P%)` footer) with `FullRedraw` anti-ghosting on open and close.

---

## 5. Wi-Fi Upload Mode, Captive Portal, mDNS & Improv Serial (`web/`)

Entering **Upload** raises the CPU to `240 MHz` and starts [`WebManager`](pala-one/src/web/mod.rs):

1. **Station vs. AP Fallback**:
   - Draws the pre-Wi-Fi Upload screen and waits `150 ms` for rail settle before radio startup, clears `wifi_force_pd`, caps TX power to `11 dBm`, disables the unused USB PHY (`ESP_PHY_CONFIG_PHY_ENABLE_USB=false`), caps `ControllerConfig` dynamic buffers (`dynamic_rx_buf_num = 16`, `dynamic_tx_buf_num = 16`), uses an 8-slot Wi-Fi event queue, and scans all channels sorted by RSSI (`failure_retry_cnt = 3`). If `.wifi_ssid` exists, `connect_station` attempts association (`16 s` cooperative timeout, retrying only on `WifiError::Disconnected`) and DHCPv4 (`20 s` non-blocking timeout with immediate `"Link lost"` fallback) while watching GPIO0 for cancel; on failure, timeout, or `DoublePress` in [`UploadScreen`](pala-one/src/ui/upload.rs), it falls back to **AP+STA mode** (`Pala-One` at `192.168.71.1`, keeping Station scanning available without dropping connected phones). On exit, `WebManager::shutdown()` drains RX queues, disconnects cleanly, drops the controller, yields so `esp-rtos` reclaims Wi-Fi task stacks, and drops back to `80 MHz`.
2. **AP & Discovery Services**:
   - **DHCP Server** ([dhcp.rs](pala-one/src/web/dhcp.rs)): UDP port 67, assigns `192.168.71.2`.
   - **Captive-Portal DNS** ([dns.rs](pala-one/src/web/dns.rs)): UDP port 53, resolves all queries to `192.168.71.1` (60s TTL).
   - **mDNS / DNS-SD Responder** ([`pala_core::mdns`](pala-core/src/mdns.rs), [mdns.rs](pala-one/src/web/mdns.rs)): UDP port 5353 (`224.0.0.251` via `smoltcp` multicast) advertises and answers `pala-one.local` and `_http._tcp.local` on both AP and Station interfaces.
3. **Multi-Socket HTTP Server** ([web/http/](pala-one/src/web/http/mod.rs), [books.rs](pala-one/src/web/http/books.rs), [settings.rs](pala-one/src/web/http/settings.rs)) & Portal ([index.html](pala-one/src/web/index.html)):
   - Manages a **3-socket TCP pool** (8 KiB RX / 4 KiB TX per socket, `10 s` idle/header and `30 s` transfer timeouts) so concurrent browser requests do not stall.
   - `GET /`, `GET /info` & `GET/POST /settings`: `GET /` streams `index.html` with the sorted LittleFS book list, cached per-book page/percent progress (`p.cur/total`), and live free space; `GET /info` returns JSON firmware version, lifetime pages read, button presses, sessions, free bytes, and live battery (`battery_pct`, `battery_charging`, `battery_mv`); `GET/POST /settings` reads/updates all 15 `DeviceSettings` values in the browser and applies rotation/dark mode immediately. Client-side JS supports **batch multi-file upload** with EPUB 3 `nav.xhtml` / EPUB 2 `toc.ncx` & TXT chapter extraction (`POST /toc`), `.pbt` compression, **Index** / **Clear Page Caches**, interactive **BM** & **Ch** (with **Scan Book** via `POST /toc/scan`) panels, `Rename`, `Reset`, `Save`, **Find & Jump**, Lock Screen utility, and **Scan** / **Forget** Wi-Fi.
   - `GET /favicon.ico`: Returns `204 No Content`.
   - `GET /book-text?file=...`: Streams decoded UTF-8 book text (`.txt` or `.pbt`) for in-browser search (or `&download=1`).
   - `GET /bookmarks?file=...`, `POST /bookmarks/add`, `POST /bookmarks/del`: Manage saved bookmarks (JSON with `&format=json` or `.txt` download attachment).
   - `GET/POST /toc?file=...`, `POST /toc/scan?file=...`, `POST /index?file=...`, `POST /clear-caches`: Manage per-book chapter indices (`/.<book>.toc` up to 16 KiB), auto-scan existing books for chapters (`scan_book_toc`), trigger full `PC01` indexing, or wipe all `.pc` files.
   - `POST /upload?file=...`: Sanitizes flat filenames, rejects existing files unless `&overwrite=1` (`409 Conflict`), checks free space (`507 Insufficient Storage`), streams through an **8 KiB** RAM buffer, and validates `.pbt` headers + block CRC-32s incrementally (4 blocks per poll via a reusable [`PbtDecoder`](pala-core/src/pbt.rs); `400 Bad Request` on invalid `.pbt`).
   - `POST /progress?file=...&page=...` (or `&pct=...`, `&offset=...`, `&reset=1`): Rejects while that file is actively uploading (`409 Conflict`). `page=N` resolves 1-based pages via [`PC01`](pala-core/src/page_cache.rs) (extending `.pc` if needed), `reset=1` clears `.p`/`.h`, and `pct`/`offset` snap to a UTF-8/word boundary.
   - `POST /rename?from=...&to=...`: Rejects if either file is actively uploading (`409 Conflict`), validates names via [`validate_rename_names`](pala-core/src/http_util.rs), renames the book plus `.p`/`.h`/`.bm`/`.pc`/`.toc` sidecars, and updates `.last_book`/`.wake_book`.
   - `POST /del?file=...`: Rejects while that file is actively uploading (`409 Conflict`), deletes the file plus sidecars (`.p`, `.h`, `.bm`, `.pc`, `.toc`), and clears matching `.last_book`/`.wake_book` markers.
   - `GET /wifi/scan`, `POST /wifi/clear` & `POST /wifi?ssid=...&pass=...`: Scans nearby 2.4 GHz networks (`format_wifi_scan_json`, `409` if uploading), clears saved credentials, and saves Station Wi-Fi credentials to LittleFS.
4. **Improv Wi-Fi Serial** ([`pala_core::improv`](pala-core/src/improv.rs), [web/mod.rs](pala-one/src/web/mod.rs)):
   - Services `UART0` both inside Upload mode (`WebManager::poll_improv`) and globally on any unlocked screen (`poll_idle_improv` with on-demand `240 MHz` `CpuBurst` and clean radio teardown) using newline-framed (`0x0A`) packets for USB-serial provisioning (`CMD_GET_CURRENT_STATE`, `CMD_GET_DEVICE_INFO`, Station/AP scanning via `CMD_GET_WIFI_NETWORKS`, and verified-before-save `CMD_WIFI_SETTINGS` that writes credentials to flash only after DHCP succeeds).

---

## 6. Power Management, Idle Light Sleep & Deep Sleep (`main.rs`, `power.rs`, `board.rs`)

- **Dynamic Loop & Hardware Light Sleep**:
  - When Wi-Fi is active (`240 MHz`): `embassy_futures::yield_now()` while busy, `2 ms` timer while idle. Leaving Upload mode or Improv forces `wifi_force_iso` + `wifi_force_pd` on the Wi-Fi power domain.
  - During active button holds/multi-click sequences (`80 MHz`): `5 ms` timer (`WAITI` idle).
  - Between page turns and when idle with Wi-Fi off (`80 MHz`): [`enter_light_sleep`](pala-one/src/power.rs) switches the CPU from the `480 MHz` BBPLL onto `40 MHz` XTAL, powers down BBPLL and digital peripherals, puts SRAM into low-power retention, and executes the ESP32-S3 hardware light-sleep sequence entirely from `IRAM` (avoiding `esp-hal 1.1.1`'s `slp_wakeup`/flash-access light-sleep bugs) before re-calibrating the `480 MHz` BBPLL on wake. Wakes immediately on `GPIO0` (`EXT1` low-level), `RTC` main timer (5 s dirty flush / `sleep_timeout`), or `UART0` activity (when RXD0 is idle high).
- **Upload Inactivity Timeout**: HTTP traffic resets `last_activity_us` via `WebManager::take_activity()`. Upload mode sleeps after **5 minutes** of inactivity (or `sleep_timeout` if shorter).
- **Deep Sleep, Fast Warm-Wake & Accidental-Wake Guard**:
  - Flushes pending settings, `/.<book>.p`, `/.<book>.pc`, and `Statistics`, arms single-shot `/.wake_book` if on `ReaderScreen`, renders either the current reading page (at `240 MHz` before dropping to `80 MHz` for the refresh wait when `keep_page_on_sleep` is enabled and no overlay is open) or `/sleep.bin` / `SLEEP_ICON` plus a 15×13 padlock badge when locked, unlistens `GPIO0`, runs `board.prepare_for_sleep()` (display sleep, `Vext` off, SX1262 pad hold, RTC pad isolation), and enters `rtc.sleep_deep` with `Ext1` wakeup on GPIO0 (`WakeupLevel::Low`).
  - When waking unlocked from deep sleep (`SleepSource::Ext1`) with **Keep Page on Sleep** enabled on `ReaderScreen`, [main.rs](pala-one/src/bin/main.rs) renders the restored page into RAM and calls `display.sync_previous_frame()`, avoiding a redundant full-panel flash while keeping subsequent partial page turns crisp.
  - When waking while `is_locked` is set, [main.rs](pala-one/src/bin/main.rs) requires holding the button (~600 ms continuous boot hold or a `LongPress`) before unlocking, returning immediately to deep sleep on brief accidental presses, and uses `discard_wake_press()` so the unlock hold does not emit a stray click.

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
