//! Pala One E-Reader Firmware Library.
//!
//! Provides hardware-backed storage ([`storage`]), internal buffered `.txt`/`.pbt` book
//! streaming, single-button gesture decoding ([`input`]), dynamic CPU frequency scaling
//! ([`power`]), persistent settings and reading statistics ([`settings`], [`statistics`]),
//! e-ink UI screens ([`ui`]), and the Wi-Fi / Improv Serial web portal ([`web`]).

#![no_std]
#![warn(missing_docs)]

extern crate alloc;

pub(crate) mod book_stream;
pub mod input;
pub mod power;
/// E-ink screens, typography, and status-bar rendering.
pub mod ui;
pub mod storage;
pub mod web;
/// Persistent reading settings and last/wake-book flash markers.
pub mod settings;
/// Lifetime reading telemetry counters persisted to flash.
pub mod statistics;
