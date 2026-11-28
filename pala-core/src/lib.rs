//! Pure, hardware-independent (`no_std`) core logic for the Pala One E-Reader.
//!
//! Houses codecs, HTTP/URL helpers, bookmark management, and page-history serialization
//! so they can be shared between the ESP32-S3 firmware (`pala-one`) and host unit tests.

#![no_std]

extern crate alloc;

pub mod battery;
pub mod bookmarks;
pub mod http_util;
pub mod page_history;
pub mod pbt;
pub mod settings_codec;
