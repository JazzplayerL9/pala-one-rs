use littlefs2::fs::Filesystem;
use crate::storage::PalaStorage;
use littlefs2::io::Read;
use littlefs2::io::Write;

#[derive(Clone, Copy, Default)]
pub struct Statistics {
    pub pages_read: u64,
    pub button_presses: u64,
    pub current_streak: u32,
    pub longest_streak: u32,
    pub total_sessions: u32,
    pub bitmap: u32,
}

impl Statistics {
    pub fn load(fs: &Filesystem<'_, PalaStorage>) -> Self {
        let mut stats = Self::default();
        let _ = fs.open_file_and_then(littlefs2::path!(".statistics"), |file| {
            let mut buf = [0u8; 32];
            if file.read(&mut buf).unwrap_or(0) == 32 {
                stats.pages_read = u64::from_le_bytes(buf[0..8].try_into().unwrap());
                stats.button_presses = u64::from_le_bytes(buf[8..16].try_into().unwrap());
                stats.current_streak = u32::from_le_bytes(buf[16..20].try_into().unwrap());
                stats.longest_streak = u32::from_le_bytes(buf[20..24].try_into().unwrap());
                stats.total_sessions = u32::from_le_bytes(buf[24..28].try_into().unwrap());
                stats.bitmap = u32::from_le_bytes(buf[28..32].try_into().unwrap());
            }
            Ok(())
        });
        stats
    }

    pub fn save(&self, fs: &Filesystem<'_, PalaStorage>) {
        let _ = fs.open_file_with_options_and_then(
            |o| o.read(true).write(true).create(true).truncate(true),
            littlefs2::path!(".statistics"),
            |file| {
                let mut buf = [0u8; 32];
                buf[0..8].copy_from_slice(&self.pages_read.to_le_bytes());
                buf[8..16].copy_from_slice(&self.button_presses.to_le_bytes());
                buf[16..20].copy_from_slice(&self.current_streak.to_le_bytes());
                buf[20..24].copy_from_slice(&self.longest_streak.to_le_bytes());
                buf[24..28].copy_from_slice(&self.total_sessions.to_le_bytes());
                buf[28..32].copy_from_slice(&self.bitmap.to_le_bytes());
                file.write(&buf).unwrap_or(0);
                Ok(())
            }
        );
    }
}
