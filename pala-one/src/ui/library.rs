use crate::ui::{ButtonAction, Screen, ScreenType, draw_cursor_list, strip_book_extension, theme_colors};
use alloc::borrow::Cow;
use alloc::format;
use alloc::string::String;
use heltec_wireless_paper::HeltecDisplay;

const BASE_ITEMS: &[&str] = &["Books", "Upload", "Statistics", "Settings", "About"];
const VISIBLE_ROWS: usize = 5;

/// Main Library hub menu with optional `"Continue: <book>"` resume entry.
pub struct LibraryScreen {
    cursor: usize,
    last_book: Option<String>,
    continue_label: Option<String>,
    loaded: bool,
}

impl Default for LibraryScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl LibraryScreen {
    /// Construct a [`LibraryScreen`] ready to load the last opened book on `init`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            cursor: 0,
            last_book: None,
            continue_label: None,
            loaded: false,
        }
    }

    fn item_count(&self) -> usize {
        BASE_ITEMS.len() + usize::from(self.last_book.is_some())
    }

    fn ensure_loaded(&mut self, fs: &littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>) {
        if !self.loaded {
            self.last_book = crate::settings::load_last_book(fs);
            self.continue_label = self.last_book.as_deref().map(format_continue_label);
            self.loaded = true;
        }
    }
}

fn format_continue_label(filename: &str) -> String {
    let stem = strip_book_extension(filename);
    let full = format!("Continue: {stem}");
    // Text starts at x=18 on a 250px wide screen -> 226px budget with right margin
    crate::ui::fonts::truncate_menu_label(&full, 226)
}

impl Screen for LibraryScreen {
    fn title(&self) -> &'static str {
        "Library"
    }

    fn init(
        &mut self,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        _settings: &crate::settings::DeviceSettings,
    ) {
        self.ensure_loaded(fs);
    }

    fn draw(
        &mut self,
        display: &mut HeltecDisplay,
        fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        settings: &crate::settings::DeviceSettings,
    ) -> Result<(), core::convert::Infallible> {
        self.ensure_loaded(fs);

        let (bg_color, fg_color) = theme_colors(settings.dark_mode);
        display.clear_buffer(bg_color);

        let count = self.item_count();
        if self.cursor >= count {
            self.cursor = 0;
        }

        draw_cursor_list(
            display,
            fg_color,
            count,
            self.cursor,
            VISIBLE_ROWS,
            (8, 18),
            (34, 19),
            |i| {
                let label: &str = if let Some(ref cont) = self.continue_label {
                    if i == 0 { cont.as_str() } else { BASE_ITEMS[i - 1] }
                } else {
                    BASE_ITEMS[i]
                };
                Cow::Borrowed(label)
            },
        )?;

        Ok(())
    }

    fn on_button(
        &mut self,
        event: crate::input::ButtonEvent,
        _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        _stats: &mut crate::statistics::Statistics,
    ) -> ButtonAction {
        let count = self.item_count();
        match event {
            crate::input::ButtonEvent::ShortPress if count > 1 => {
                self.cursor = (self.cursor + 1) % count;
                ButtonAction::Redraw
            }
            crate::input::ButtonEvent::DoublePress => {
                let base_idx = if let Some(ref book) = self.last_book {
                    if self.cursor == 0 {
                        return ButtonAction::Switch(ScreenType::Reader(book.clone()));
                    }
                    self.cursor - 1
                } else {
                    self.cursor
                };
                match BASE_ITEMS.get(base_idx).copied() {
                    Some("Books") => ButtonAction::Switch(ScreenType::BookList),
                    Some("Upload") => ButtonAction::Switch(ScreenType::Upload),
                    Some("Statistics") => ButtonAction::Switch(ScreenType::Statistics),
                    Some("Settings") => ButtonAction::Switch(ScreenType::Settings),
                    Some("About") => ButtonAction::Switch(ScreenType::About),
                    _ => ButtonAction::None,
                }
            }
            _ => ButtonAction::None,
        }
    }
}
