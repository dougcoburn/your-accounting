//! Clock and ids for the local `ya` process. Tests inject their own.

use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use accounting_kernel::v2::{Clock, IdSource, Kernel, ObservationImport};

use crate::error::ImportError;

pub struct UtcClock;

impl Clock for UtcClock {
    fn now_utc(&mut self) -> String {
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        format_unix_utc(secs)
    }
}

pub struct RandomIds;

impl IdSource for RandomIds {
    fn next_id(&mut self) -> String {
        let millis = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_millis() as u64)
            .unwrap_or(0);
        let mut bytes = [0u8; 16];
        bytes[0] = (millis >> 40) as u8;
        bytes[1] = (millis >> 32) as u8;
        bytes[2] = (millis >> 24) as u8;
        bytes[3] = (millis >> 16) as u8;
        bytes[4] = (millis >> 8) as u8;
        bytes[5] = millis as u8;
        if let Ok(mut random) = File::open("/dev/urandom") {
            let _ = random.read_exact(&mut bytes[6..]);
        }
        crockford(&bytes)
    }
}

pub fn open_local(data_dir: &Path) -> Result<Kernel, ImportError> {
    let evidence = data_dir.join("evidence");
    std::fs::create_dir_all(&evidence).map_err(|_| ImportError::file("database"))?;
    std::fs::create_dir_all(data_dir.join("db")).map_err(|_| ImportError::file("database"))?;
    let import = ObservationImport::new(evidence);
    let mut kernel = Kernel::open_with(
        data_dir.join("db").join("ledger.sqlite"),
        Box::new(UtcClock),
        Box::new(RandomIds),
        "ya",
        vec![import.participant()],
    )
    .map_err(ImportError::kernel)?;
    import.register_doctor_checks(&mut kernel);
    Ok(kernel)
}

/// Open one entity database: `<data>/db/<slug>.sqlite`, with evidence under
/// `<data>/evidence/<slug>/` (ADR 0004: evidence is per entity database).
/// The caller checks that `slug` is a registry slug.
pub fn open_entity(data_dir: &Path, slug: &str) -> Result<Kernel, ImportError> {
    if slug.is_empty()
        || !slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(ImportError::file("entity"));
    }
    let evidence = data_dir.join("evidence").join(slug);
    std::fs::create_dir_all(&evidence).map_err(|_| ImportError::file("database"))?;
    std::fs::create_dir_all(data_dir.join("db")).map_err(|_| ImportError::file("database"))?;
    let import = ObservationImport::new(evidence);
    let mut kernel = Kernel::open_with(
        data_dir.join("db").join(format!("{slug}.sqlite")),
        Box::new(UtcClock),
        Box::new(RandomIds),
        "ya",
        vec![import.participant()],
    )
    .map_err(ImportError::kernel)?;
    import.register_doctor_checks(&mut kernel);
    Ok(kernel)
}

/// A fresh ULID-shaped id from the same source the local kernel uses.
pub fn new_id() -> String {
    RandomIds.next_id()
}

fn crockford(bytes: &[u8; 16]) -> String {
    const ALPH: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut value = u128::from_be_bytes(*bytes);
    let mut out = [b'0'; 26];
    for slot in out.iter_mut().rev() {
        *slot = ALPH[(value & 31) as usize];
        value >>= 5;
    }
    String::from_utf8(out.to_vec()).unwrap_or_else(|_| "00000000000000000000000000".to_string())
}

pub(crate) fn format_unix_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

fn civil_from_days(z: i64) -> (i32, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let year = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { year + 1 } else { year };
    (year as i32, month as u32, day as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unix_epoch_and_a_later_utc_day() {
        assert_eq!(format_unix_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_unix_utc(1_795_925_580), "2026-11-29T04:13:00Z");
    }
}
