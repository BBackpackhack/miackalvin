//! Extract creation timestamps from UUIDv7 ids.

use chrono::{DateTime, TimeZone, Utc};
use uuid::Uuid;

/// Creation time encoded in a UUIDv7 (falls back to the epoch for other versions).
pub fn timestamp_of(id: Uuid) -> DateTime<Utc> {
    let ms = id
        .get_timestamp()
        .map(|ts| {
            let (s, ns) = ts.to_unix();
            (s as i64) * 1000 + (ns / 1_000_000) as i64
        })
        .unwrap_or(0);
    Utc.timestamp_millis_opt(ms).single().unwrap_or_default()
}

/// The smallest UUIDv7 for a given timestamp — handy for `before:`/`after:` search filters.
pub fn min_id_at(t: DateTime<Utc>) -> Uuid {
    let ms = t.timestamp_millis().max(0) as u64;
    let mut b = [0u8; 16];
    b[0..6].copy_from_slice(&ms.to_be_bytes()[2..8]);
    b[6] = 0x70; // version 7
    b[8] = 0x80; // RFC 4122 variant
    Uuid::from_bytes(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn v7_roundtrip() {
        let before = Utc::now();
        let id = Uuid::now_v7();
        let t = timestamp_of(id);
        assert!((t - before).num_milliseconds().abs() < 1000);
        let min = min_id_at(t);
        assert!(min <= id);
    }
}
