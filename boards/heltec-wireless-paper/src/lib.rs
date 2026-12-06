//! Board support package for the Heltec Wireless Paper (ESP32-S3) e-reader hardware.
//!
//! Exposes [`HeltecWirelessPaper`] board initialization / deep-sleep preparation and
//! [`HeltecDisplay`] for driving the 250×122 monochrome e-ink panel over SPI.

#![no_std]
#![warn(missing_docs)]

pub use embedded_graphics;

/// ESP32-S3 pin wiring, SX1262 `LoRa` cold-sleep setup, and deep-sleep preparation.
pub mod board;
/// 250×122 monochrome e-paper controller driver implementing `embedded-graphics`.
pub mod display;

pub use board::{BoardRevision, HeltecWirelessPaper};
pub use display::{DisplayError, EpaperSpi, HeltecDisplay};
