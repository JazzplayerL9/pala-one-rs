//! Pala One E-Reader Firmware Library.
//!
//! Provides hardware-backed storage ([`storage`]), buffered `.txt`/`.pbt` book streaming
//! ([`book_stream`]), single-button gesture decoding ([`input`]), persistent settings and
//! reading statistics ([`settings`], [`statistics`]), e-ink UI screens ([`ui`]), and the
//! Wi-Fi / Improv Serial web portal ([`web`]).

#![no_std]

extern crate alloc;

pub mod book_stream;
pub mod input;
pub mod power;
pub mod ui;
pub mod storage;
pub mod web;
pub mod settings;
pub mod statistics;
