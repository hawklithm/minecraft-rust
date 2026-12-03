//! Pinned Minecraft 26.3 `SupportType.FULL` face answers for DOWN.
//! Dynamic-shape states are deliberately stored as Unknown.
use std::sync::OnceLock;

const DATA: &[u8] = include_bytes!("../data/sturdy_faces_26_3.bin");
pub const PROTOCOL: u32 = 777;
pub const STATE_COUNT: u32 = 35_723;
pub const PINNED_JAR_SHA256: &str = "a362163eec5d1612d520772bc16e5b39c09e3b234fdc045f56bf544284ee8ae6";
const HEADER_LEN: usize = 52;
const VALUES_LEN: usize = STATE_COUNT as usize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Support {
    Unknown,
    NotSturdy,
    Sturdy,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DataError {
    Header,
    PinnedJar,
    Length,
    Checksum,
    InvalidValue,
}

#[derive(Debug)]
pub struct SturdyFaceTable {
    values: Vec<u8>,
}

impl SturdyFaceTable {
    pub fn parse(bytes: &[u8]) -> Result<Self, DataError> {
        if bytes.len() < HEADER_LEN || &bytes[..4] != b"SFD1"
            || u32::from_be_bytes(bytes[4..8].try_into().unwrap()) != PROTOCOL
            || u32::from_be_bytes(bytes[8..12].try_into().unwrap()) != STATE_COUNT
        {
            return Err(DataError::Header);
        }
        let expected_jar: [u8; 32] = (0..32)
            .map(|i| u8::from_str_radix(&PINNED_JAR_SHA256[i * 2..i * 2 + 2], 16).unwrap())
            .collect::<Vec<_>>().try_into().unwrap();
        if bytes[12..44] != expected_jar { return Err(DataError::PinnedJar); }
        if bytes.len() != HEADER_LEN + VALUES_LEN { return Err(DataError::Length); }
        let values = &bytes[HEADER_LEN..];
        if u64::from_be_bytes(bytes[44..52].try_into().unwrap()) != checksum(values) {
            return Err(DataError::Checksum);
        }
        if values.iter().any(|value| *value > 2) { return Err(DataError::InvalidValue); }
        Ok(Self { values: values.to_vec() })
    }

    pub fn state_count(&self) -> usize { self.values.len() }

    pub fn support(&self, state_id: u32) -> Option<Support> {
        match *self.values.get(state_id as usize)? {
            0 => Some(Support::Unknown),
            1 => Some(Support::NotSturdy),
            2 => Some(Support::Sturdy),
            _ => None,
        }
    }

    /// Unknown and invalid state ids fail closed as `None`.
    pub fn full_down(&self, state_id: u32) -> Option<bool> {
        match self.support(state_id)? {
            Support::Unknown => None,
            Support::NotSturdy => Some(false),
            Support::Sturdy => Some(true),
        }
    }
}

fn checksum(values: &[u8]) -> u64 {
    values.iter().fold(0xcbf29ce484222325u64, |hash, value| {
        (hash ^ *value as u64).wrapping_mul(0x100000001b3)
    })
}

static TABLE: OnceLock<Result<SturdyFaceTable, DataError>> = OnceLock::new();

pub fn table() -> Result<&'static SturdyFaceTable, DataError> {
    TABLE.get_or_init(|| SturdyFaceTable::parse(DATA)).as_ref().map_err(|error| *error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_native_sturdy_table_has_expected_identity_and_dynamic_unknowns() {
        let table = table().unwrap();
        assert_eq!(table.state_count(), STATE_COUNT as usize);
        assert_eq!(table.full_down(0), Some(false), "air is not full-sturdy");
        assert_eq!(table.full_down(1), Some(true), "stone is full-sturdy");
        assert_eq!(table.support(5_474), Some(Support::Sturdy), "oak stair is cacheable in 26.3");
        assert_eq!(table.support(30_519), Some(Support::Unknown), "dynamic powder snow is unknown");
        assert_eq!(table.full_down(30_519), None);
        assert_eq!(table.support(STATE_COUNT), None, "out-of-range states are unknown");
    }

    #[test]
    fn parser_rejects_wrong_pinned_identity_checksum_and_length() {
        assert_eq!(SturdyFaceTable::parse(&DATA[..DATA.len() - 1]).unwrap_err(), DataError::Length);
        let mut wrong = DATA.to_vec();
        wrong[12] ^= 1;
        assert_eq!(SturdyFaceTable::parse(&wrong).unwrap_err(), DataError::PinnedJar);
        let mut corrupt = DATA.to_vec();
        corrupt[HEADER_LEN] ^= 1;
        assert_eq!(SturdyFaceTable::parse(&corrupt).unwrap_err(), DataError::Checksum);
        let mut bad_value = DATA.to_vec();
        bad_value[HEADER_LEN] = 3;
        let sum = checksum(&bad_value[HEADER_LEN..]);
        bad_value[44..52].copy_from_slice(&sum.to_be_bytes());
        assert_eq!(SturdyFaceTable::parse(&bad_value).unwrap_err(), DataError::InvalidValue);
    }
}
