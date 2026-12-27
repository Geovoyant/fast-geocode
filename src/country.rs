use std::fmt;

use crate::error::{Error, Result};

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct CountryCode([u8; 2]);

impl CountryCode {
    pub fn parse(code: &str) -> Option<Self> {
        let bytes = code.trim().as_bytes();
        let [first, second] = bytes else {
            return None;
        };
        (first.is_ascii_alphabetic() && second.is_ascii_alphabetic())
            .then(|| Self([first.to_ascii_uppercase(), second.to_ascii_uppercase()]))
    }

    pub(crate) fn of_iso(code: &str) -> Option<Self> {
        match code.len() {
            3 => crate::iso::alpha2_of(code).and_then(Self::parse),
            _ => Self::parse(code),
        }
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).expect("country codes are ASCII")
    }

    pub(crate) fn to_u16(self) -> u16 {
        u16::from_be_bytes(self.0)
    }

    pub(crate) fn from_u16(value: u16) -> Option<Self> {
        Self::parse(std::str::from_utf8(&value.to_be_bytes()).ok()?)
    }

    pub(crate) fn from_stored(value: u64) -> Result<Option<Self>> {
        match value {
            0 => Ok(None),
            value => u16::try_from(value)
                .ok()
                .and_then(Self::from_u16)
                .map(Some)
                .ok_or(Error::Decode("not a country code")),
        }
    }
}

impl fmt::Debug for CountryCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

impl fmt::Display for CountryCode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}
