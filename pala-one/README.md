# Pala One Rust Firmware

This is a modern, Rust-based firmware rewrite for the **Pala One E-Reader**, built on top of the Heltec Wireless Paper (ESP32-S3) development board. 

The goal of this firmware is to provide a highly robust, memory-safe, and performant reading experience utilizing the `embedded-graphics` and `esp-hal` ecosystems.

## Features
- **Library Management**: View, read, and manage your local `.txt` books directly from the device.
- **Reading Engine**: A robust text-layout engine that supports smart line-breaking (including hyphens and punctuation) and persistent bookmarking. Your reading progress is saved automatically.
- **Web Portal (Wi-Fi AP)**: Boot into an Access Point mode ("Pala One") to access a polished Web UI. Drag and drop `.txt` books and `.bin` screensavers directly to your device.
- **Settings & Customization**: Toggle between Dark Mode and Light Mode, and optionally invert the physical button mapping to suit your holding style.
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
- **Short Press**: Turn page, scroll down lists, or cycle through menu options.
- **Medium Press** (~500ms): Select the current menu item or return to the Library from a book.
- **Long Press** (>1.5s): Lock the device and display the screensaver. Press again to wake.

## Uploading Books & Screensavers
1. In the main Library menu, select **Upload**.
2. Connect your computer or smartphone to the **Pala One** Wi-Fi network.
3. Open a browser and navigate to `http://192.168.71.1/`.
4. Drag and drop `.txt` files to add books. 
5. Drag and drop a `sleep.bin` file (250x122 1-bit XBM format) to set a custom screensaver.
