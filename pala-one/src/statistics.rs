use littlefs2::fs::Filesystem;
use littlefs2::io::Write as _;
use crate::storage::PalaStorage;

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
            let mut total = 0;
            while total < buf.len() {
                match file.read(&mut buf[total..]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => total += n,
                }
            }
            if total == 32 {
                stats.pages_read = u64::from_le_bytes([buf[0], buf[1], buf[2], buf[3], buf[4], buf[5], buf[6], buf[7]]);
                stats.button_presses = u64::from_le_bytes([buf[8], buf[9], buf[10], buf[11], buf[12], buf[13], buf[14], buf[15]]);
                stats.current_streak = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]);
                stats.longest_streak = u32::from_le_bytes([buf[20], buf[21], buf[22], buf[23]]);
                stats.total_sessions = u32::from_le_bytes([buf[24], buf[25], buf[26], buf[27]]);
                stats.bitmap = u32::from_le_bytes([buf[28], buf[29], buf[30], buf[31]]);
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
                file.write_all(&buf)?;
                Ok(())
            }
        );
    }
}
