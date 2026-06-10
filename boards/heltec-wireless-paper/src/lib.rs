#![no_std]

pub use embedded_graphics;

pub mod board;
pub mod display;

pub use board::{BoardRevision, HeltecWirelessPaper};
pub use display::{DisplayError, EpaperSpi, HeltecDisplay};
