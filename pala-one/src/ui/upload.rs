use super::{ButtonAction, Screen, ScreenType};
use crate::input::ButtonEvent;
use embedded_graphics::{
    pixelcolor::BinaryColor,
    prelude::*,
    text::Text,
};
use heltec_wireless_paper::HeltecDisplay;
use u8g2_fonts::{fonts, U8g2TextStyle};

pub struct UploadScreen {
    pub ssid: Option<alloc::string::String>,
    pub ip: Option<alloc::string::String>,
    pub is_ap: bool,
    pub improv_state: Option<&'static str>,
    pub reset_requested: bool,
}

impl Default for UploadScreen {
    fn default() -> Self {
        Self::new()
    }
}

impl UploadScreen {
    #[must_use]
    pub fn new() -> Self {
        Self {
            ssid: None,
            ip: None,
            is_ap: true,
            improv_state: Some("Ready"),
            reset_requested: false,
        }
    }
}

impl Screen for UploadScreen {
    fn title(&self) -> &'static str {
        "Web Upload"
    }

    fn draw(&mut self, display: &mut HeltecDisplay, _fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, settings: &crate::settings::DeviceSettings) -> Result<(), core::convert::Infallible> {
        let bg_color = if settings.dark_mode { BinaryColor::On } else { BinaryColor::Off };
        let fg_color = if settings.dark_mode { BinaryColor::Off } else { BinaryColor::On };
        display.clear_buffer(bg_color);

        let title_style = U8g2TextStyle::new(fonts::u8g2_font_helvB14_te, fg_color);
        let body_style = U8g2TextStyle::new(fonts::u8g2_font_helvR12_te, fg_color);

        if self.is_ap {
            Text::new("WiFi Active (AP)", Point::new(10, 38), title_style.clone()).draw(display)?;
            Text::new("Network: Pala-One", Point::new(10, 56), body_style.clone()).draw(display)?;
            Text::new("Open http://192.168.71.1/", Point::new(10, 74), body_style.clone()).draw(display)?;
            
            let state_str = self.improv_state.unwrap_or("Ready");
            let mut state_msg = alloc::string::String::new();
            let _ = core::fmt::write(&mut state_msg, format_args!("Status: {state_str}"));
            Text::new(&state_msg, Point::new(10, 92), body_style.clone()).draw(display)?;
            Text::new("3x: Exit", Point::new(10, 114), body_style).draw(display)?;
        } else {
            let heading = if self.ip.is_some() { "WiFi Connected" } else { "Connecting to WiFi..." };
            Text::new(heading, Point::new(10, 38), title_style.clone()).draw(display)?;
            
            let ssid = self.ssid.as_deref().unwrap_or("Unknown");
            let mut ssid_msg = alloc::string::String::new();
            let _ = core::fmt::write(&mut ssid_msg, format_args!("Network: {ssid}"));
            let ssid_fit = crate::ui::fonts::truncate_menu_label(&ssid_msg, 236);
            Text::new(&ssid_fit, Point::new(10, 56), body_style.clone()).draw(display)?;
            if let Some(ip) = &self.ip {
                Text::new("http://pala-one.local/", Point::new(10, 74), body_style.clone())
                    .draw(display)?;
                let mut ip_msg = alloc::string::String::new();
                let _ = core::fmt::write(&mut ip_msg, format_args!("IP: {ip}"));
                Text::new(&ip_msg, Point::new(10, 92), body_style.clone()).draw(display)?;
            } else {
                Text::new("Obtaining IP (DHCP)...", Point::new(10, 74), body_style.clone()).draw(display)?;
            }
            Text::new("2x: Reset WiFi | 3x: Exit", Point::new(10, 114), body_style).draw(display)?;
        }

        Ok(())
    }

    fn on_button(&mut self, event: crate::input::ButtonEvent, fs: &mut littlefs2::fs::Filesystem<'_, crate::storage::PalaStorage>, _stats: &mut crate::statistics::Statistics) -> ButtonAction {
        match event {
            ButtonEvent::LongPress | ButtonEvent::TriplePress => {
                ButtonAction::Switch(ScreenType::Library)
            }
            ButtonEvent::DoublePress => {
                let _ = fs.remove(littlefs2::path!(".wifi_ssid"));
                let _ = fs.remove(littlefs2::path!(".wifi_pass"));
                self.reset_requested = true;
                ButtonAction::Redraw
            }
            _ => ButtonAction::None,
        }
    }
}
