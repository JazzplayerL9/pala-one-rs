# Pala One Rust Firmware

This is a modern, Rust-based firmware rewrite for the **Pala One E-Reader**, built on top of the Heltec Wireless Paper (ESP32-S3) development board. 

The goal of this firmware is to provide a highly robust, memory-safe, and performant reading experience utilizing the `embedded-graphics` and `esp-hal` ecosystems.

## Features
- **Library Management**: View, read, and manage your local `.txt` books directly from the device.
- **Reading Engine**: A robust text-layout engine that supports smart line-breaking (including hyphens and punctuation) and persistent bookmarking. Your reading progress is saved automatically.
- **Web Portal (Wi-Fi AP)**: Boot into an Access Point mode ("Pala-One") to access a polished Web UI, or provision your home Wi-Fi over Improv Serial. Drag and drop `.txt` books and `.bin` screensavers directly to your device.
- **Settings & Customization**: Toggle between Dark Mode and Light Mode, adjust font size, margins, and sleep timeout.
- **Deep Sleep & Screensavers**: To preserve battery life, the device enters deep sleep. It can display a built-in Pala One icon or a custom user-uploaded `sleep.bin` screensaver. 
- **Statistics**: Tracks lifetime pages read and total button presses, continuously persisted to flash.

## Hardware Requirements
- **Heltec Wireless Paper** (v1.1 or v1.2) - ESP32-S3 with e-ink display.
- Optional 3D printed Pala One enclosure and custom tactile buttons.

## Setup and Flashing
This project uses the `esp-hal` ecosystem. To flash the firmware to your board, you will need the standard Rust embedded toolchain for ESP32.

1. Install `cargo-espflash` (or `espflash`).
2. Run the following command to build and flash the firmware:
   ```sh
   cargo run --release -p pala-one
   ```

## Controls
- **Short Press**: Next item, turn page, or scroll down lists.
- **Double Press**: Select menu item, toggle setting, or reset Wi-Fi on Upload screen.
- **Triple Press**: Return to the Library (saves settings when leaving Settings).
- **Long Press** (>800ms): Lock/unlock the device and display the screensaver (or exit Upload mode).

## Uploading Books & Screensavers
1. In the main Library menu, select **Upload**.
2. Connect your computer or smartphone to the **Pala-One** Wi-Fi network (or use saved Station Wi-Fi).
3. Open a browser and navigate to `http://192.168.71.1/` (or the displayed Station IP).
4. Drag and drop `.txt` or `.epub` files to add books (`.epub` files are converted to `.txt` in the browser).
5. Use the **Lock Screen / Screensaver** card to convert any image or upload a `sleep.bin` file (250×122 1-bit XBM format).

## Credits & Attribution
- Built for the **Pala One** e-reader project by **Paul Lagier** ([pala-one-firmware](https://github.com/PaulLagier/pala-one-firmware)).
- The built-in sleep icon (`SLEEP_ICON` in `src/ui/sleep_icon.rs`), default button click timings, and padlock badge geometry are derived from `pala-one-firmware`.
- **Upstream notice**: Pala One design, branding, documentation, and paid Ko-fi project assets remain copyright © Paul Lagier. This firmware is shared for personal and educational use only; do not reupload or commercially redistribute paid project assets.
