use alloc::vec::Vec;

const MAX_HISTORY_ENTRIES: usize = 64;

/// Encode the most recent `MAX_HISTORY_ENTRIES` page offsets as little-endian `u32` values.
#[must_use]
pub fn encode_page_history(history: &[usize]) -> Vec<u8> {
    let start = history.len().saturating_sub(MAX_HISTORY_ENTRIES);
    let slice = &history[start..];
    let mut out = Vec::with_capacity(slice.len() * 4);
    for &offset in slice {
        out.extend_from_slice(&(offset as u32).to_le_bytes());
    }
    out
}

/// Decode little-endian `u32` page offsets from a history file.
#[must_use]
pub fn decode_page_history(data: &[u8]) -> Vec<usize> {
    let count = data.len() / 4;
    let mut out = Vec::with_capacity(count);
    for chunk in data.chunks_exact(4) {
        let val = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]) as usize;
        out.push(val);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_bounds_history() {
        let history: Vec<usize> = (0..100).map(|i| i * 250).collect();
        let encoded = encode_page_history(&history);
        assert_eq!(encoded.len(), MAX_HISTORY_ENTRIES * 4);
        let decoded = decode_page_history(&encoded);
        assert_eq!(decoded.len(), MAX_HISTORY_ENTRIES);
        assert_eq!(decoded[0], 36 * 250);
        assert_eq!(*decoded.last().unwrap(), 99 * 250);
    }
}
