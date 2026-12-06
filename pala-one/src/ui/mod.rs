use heltec_wireless_paper::HeltecDisplay;
use alloc::string::String;

pub mod library;
pub mod reader;
pub mod book_list;
pub mod upload;
pub mod statusbar;
pub mod settings;
pub mod statistics;
pub mod sleep_icon;
pub mod about;
pub mod storage_recovery;
pub mod fonts;

pub trait Screen {
    /// Return the title of the screen to be displayed in the status bar
    fn title(&self) -> &str;

    /// Perform any initial filesystem loading right after entering the screen.
    fn init(
        &mut self,
        _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>,
        _settings: &crate::settings::DeviceSettings,
    ) {
    }

    /// Draw the screen to the display.
    fn draw(&mut self, display: &mut HeltecDisplay, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, settings: &crate::settings::DeviceSettings) -> Result<(), core::convert::Infallible>;
    
    /// Handle a button event and report whether a redraw or screen transition is needed.
    fn on_button(&mut self, event: crate::input::ButtonEvent, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, stats: &mut crate::statistics::Statistics) -> ButtonAction;
}

pub enum ButtonAction {
    None,
    Redraw,
    FullRedraw,
    Switch(ScreenType),
}

pub enum ScreenType {
    Library,
    BookList,
    Reader(String),
    Upload,
    Settings,
    Statistics,
    About,
}
