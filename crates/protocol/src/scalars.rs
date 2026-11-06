//! Canonical wire scalars. Each type accepts exactly one textual form so the
//! same value never has two valid encodings in v1 documents.

use crate::limits::{MAX_NAME_UTF8_BYTES, MAX_WIRE_INTEGER};
use serde::{Deserialize, Deserializer, Serialize, Serializer, de};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

/// Logical UUID on the wire: lowercase hyphenated, never nil or max.
/// Roles (vault, node, blob, ...) are given by the field, not by the type;
/// conversion to the domain newtypes happens at the protocol boundary.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct WireId(Uuid);

impl WireId {
    pub fn new_random() -> Self {
        Self(Uuid::new_v4())
    }

    pub fn from_uuid(uuid: Uuid) -> Option<Self> {
        (!uuid.is_nil() && !uuid.is_max()).then_some(Self(uuid))
    }

    pub fn parse(text: &str) -> Option<Self> {
        let uuid = Uuid::try_parse(text).ok()?;
        let canonical = uuid.hyphenated().to_string();
        (canonical == text).then_some(())?;
        Self::from_uuid(uuid)
    }

    pub const fn as_uuid(&self) -> &Uuid {
        &self.0
    }
}

impl fmt::Display for WireId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(&self.0.hyphenated(), f)
    }
}

impl fmt::Debug for WireId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "WireId({self})")
    }
}

impl Serialize for WireId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for WireId {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).ok_or_else(|| {
            de::Error::custom("uuid must be lowercase hyphenated, not nil and not max")
        })
    }
}

/// Canonical decimal: what `i64::to_string` prints. No `+`, no leading
/// zeros, no `-0`, no whitespace.
fn parse_canonical_i64(text: &str) -> Option<i64> {
    let value: i64 = text.parse().ok()?;
    (value.to_string() == text).then_some(value)
}

/// Telegram chat of a vault document. GramVault uses channels only, whose
/// TDLib chat identifiers are negative; carried as a decimal string.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct ChatId(i64);

impl ChatId {
    pub fn new(value: i64) -> Option<Self> {
        (value < 0).then_some(Self(value))
    }

    pub const fn get(self) -> i64 {
        self.0
    }
}

/// Final (server-confirmed) TDLib message identifier, decimal string, > 0.
/// Temporary identifiers returned by sendMessage must never be written.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct MessageId(i64);

impl MessageId {
    pub fn new(value: i64) -> Option<Self> {
        (value > 0).then_some(Self(value))
    }

    pub const fn get(self) -> i64 {
        self.0
    }
}

macro_rules! decimal_string_serde {
    ($type:ident, $message:literal) => {
        impl Serialize for $type {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.collect_str(&self.0)
            }
        }

        impl<'de> Deserialize<'de> for $type {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let text = String::deserialize(deserializer)?;
                parse_canonical_i64(&text)
                    .and_then($type::new)
                    .ok_or_else(|| de::Error::custom($message))
            }
        }
    };
}

decimal_string_serde!(
    ChatId,
    "chat_id must be a canonical negative decimal string"
);
decimal_string_serde!(
    MessageId,
    "message_id must be a canonical positive decimal string"
);

/// Final location of a confirmed Telegram document.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RemoteLocator {
    pub chat_id: ChatId,
    pub message_id: MessageId,
}

/// Non-negative JSON integer in the SQLite INTEGER range (seq, revision,
/// size, counters). Floats are already rejected by the strict reader.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct WireInt(u64);

impl WireInt {
    pub const ZERO: Self = Self(0);
    pub const ONE: Self = Self(1);

    pub const fn new(value: u64) -> Option<Self> {
        if value <= MAX_WIRE_INTEGER {
            Some(Self(value))
        } else {
            None
        }
    }

    pub const fn get(self) -> u64 {
        self.0
    }

    pub fn checked_add(self, other: u64) -> Option<Self> {
        self.0.checked_add(other).and_then(Self::new)
    }
}

impl Serialize for WireInt {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_u64(self.0)
    }
}

impl<'de> Deserialize<'de> for WireInt {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = u64::deserialize(deserializer)?;
        Self::new(value).ok_or_else(|| de::Error::custom("integer above the SQLite INTEGER range"))
    }
}

/// Informative UTC instant: `YYYY-MM-DDTHH:MM:SS[.f{1,9}]Z`. Never used to
/// order the chain or resolve forks; kept as the exact received text.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Timestamp(String);

impl Timestamp {
    pub fn parse(text: &str) -> Option<Self> {
        valid_timestamp(text).then(|| Self(text.to_owned()))
    }

    /// Whole-second UTC timestamp for producers.
    pub fn from_system_time(time: SystemTime) -> Option<Self> {
        let seconds = time.duration_since(UNIX_EPOCH).ok()?.as_secs();
        let days = i64::try_from(seconds / 86_400).ok()?;
        let in_day = seconds % 86_400;
        let (year, month, day) = civil_from_days(days);
        if !(1..=9999).contains(&year) {
            return None;
        }
        Self::parse(&format!(
            "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
            in_day / 3600,
            in_day % 3600 / 60,
            in_day % 60
        ))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Howard Hinnant's days-to-civil algorithm, proleptic Gregorian calendar.
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

fn valid_timestamp(text: &str) -> bool {
    let raw = text.as_bytes();
    if raw.len() < 20 || raw[raw.len() - 1] != b'Z' {
        return false;
    }
    let digits = |range: std::ops::Range<usize>| -> Option<u32> {
        let slice = raw.get(range)?;
        slice.iter().all(u8::is_ascii_digit).then_some(())?;
        slice
            .iter()
            .try_fold(0u32, |acc, d| Some(acc * 10 + u32::from(d - b'0')))
    };
    let separators = [(4, b'-'), (7, b'-'), (10, b'T'), (13, b':'), (16, b':')];
    if separators.iter().any(|(index, byte)| raw[*index] != *byte) {
        return false;
    }
    let (Some(year), Some(month), Some(day), Some(hour), Some(minute), Some(second)) = (
        digits(0..4),
        digits(5..7),
        digits(8..10),
        digits(11..13),
        digits(14..16),
        digits(17..19),
    ) else {
        return false;
    };
    let fraction = &raw[19..raw.len() - 1];
    let fraction_ok = fraction.is_empty()
        || (fraction[0] == b'.'
            && (2..=10).contains(&fraction.len())
            && fraction[1..].iter().all(u8::is_ascii_digit));
    let leap = (year % 4 == 0 && year % 100 != 0) || year % 400 == 0;
    let month_days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    fraction_ok
        && year >= 1
        && (1..=month_days).contains(&day)
        && hour < 24
        && minute < 60
        && second < 60
}

impl Serialize for Timestamp {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for Timestamp {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text)
            .ok_or_else(|| de::Error::custom("timestamp must be RFC 3339 UTC ending in Z"))
    }
}

/// Original logical name as typed by the user (not normalized). Syntactic
/// v1 rules only; `name_key` and vault policy belong to domain/reducer.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct WireName(String);

/// Why a name is rejected; stable codes without echoing the name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum NameError {
    Empty,
    TooLong,
    DotName,
    Separator,
    Control,
}

impl NameError {
    pub const fn reason(self) -> &'static str {
        match self {
            Self::Empty => "name is empty",
            Self::TooLong => "name exceeds the UTF-8 byte limit",
            Self::DotName => "name is . or ..",
            Self::Separator => "name contains / or \\",
            Self::Control => "name contains a control character",
        }
    }
}

impl WireName {
    pub fn parse(text: &str) -> Result<Self, NameError> {
        check_name(text, MAX_NAME_UTF8_BYTES)?;
        Ok(Self(text.to_owned()))
    }

    /// Checks a stricter vault policy published in the bootstrap.
    pub fn within(&self, max_utf8_bytes: u64) -> bool {
        self.0.len() as u64 <= max_utf8_bytes
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

fn check_name(text: &str, max_bytes: u64) -> Result<(), NameError> {
    if text.is_empty() {
        return Err(NameError::Empty);
    }
    if text.len() as u64 > max_bytes {
        return Err(NameError::TooLong);
    }
    if text == "." || text == ".." {
        return Err(NameError::DotName);
    }
    if text.contains(['/', '\\']) {
        return Err(NameError::Separator);
    }
    if text.chars().any(char::is_control) {
        return Err(NameError::Control);
    }
    Ok(())
}

impl Serialize for WireName {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for WireName {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = String::deserialize(deserializer)?;
        Self::parse(&text).map_err(|error| de::Error::custom(error.reason()))
    }
}

/// `deserialize_with` helper: the field must be present, `null` allowed.
/// Plain `Option` fields would silently accept an omitted key.
pub(crate) fn required_nullable<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(deserializer)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn uuid_form_is_canonical_only() {
        let text = "11111111-1111-4111-8111-111111111111";
        assert_eq!(WireId::parse(text).unwrap().to_string(), text);
        for invalid in [
            "11111111-1111-4111-8111-11111111111A",
            "{11111111-1111-4111-8111-111111111111}",
            "11111111111141118111111111111111",
            "urn:uuid:11111111-1111-4111-8111-111111111111",
            "00000000-0000-0000-0000-000000000000",
            "ffffffff-ffff-ffff-ffff-ffffffffffff",
            " 11111111-1111-4111-8111-111111111111",
        ] {
            assert!(WireId::parse(invalid).is_none(), "{invalid}");
        }
    }

    #[test]
    fn telegram_ids_are_canonical_decimal_strings() {
        assert_eq!(parse_canonical_i64("-1001234567890"), Some(-1001234567890));
        for invalid in ["+5", "05", "-0", " 5", "5 ", "", "9223372036854775808"] {
            assert_eq!(parse_canonical_i64(invalid), None, "{invalid}");
        }
        assert!(ChatId::new(5).is_none());
        assert!(MessageId::new(0).is_none());
        let locator: RemoteLocator =
            serde_json::from_str(r#"{"chat_id":"-100123","message_id":"1048576"}"#).unwrap();
        assert_eq!(locator.message_id.get(), 1_048_576);
        assert!(
            serde_json::from_str::<RemoteLocator>(r#"{"chat_id":-100123,"message_id":"1"}"#)
                .is_err()
        );
    }

    #[test]
    fn integers_stay_in_sqlite_range() {
        assert_eq!(
            WireInt::new(i64::MAX as u64).unwrap().get(),
            i64::MAX as u64
        );
        assert!(WireInt::new(i64::MAX as u64 + 1).is_none());
        assert!(
            WireInt::new(i64::MAX as u64)
                .unwrap()
                .checked_add(1)
                .is_none()
        );
    }

    #[test]
    fn timestamps_are_strict_utc() {
        for valid in [
            "2026-11-06T12:00:00Z",
            "2024-02-29T23:59:59.123456789Z",
            "0001-01-01T00:00:00.1Z",
        ] {
            assert!(Timestamp::parse(valid).is_some(), "{valid}");
        }
        for invalid in [
            "2026-11-06T12:00:00+00:00",
            "2026-11-06 12:00:00Z",
            "2025-02-29T00:00:00Z",
            "2026-13-01T00:00:00Z",
            "2026-11-06T24:00:00Z",
            "2026-11-06T12:00:60Z",
            "2026-11-06T12:00:00.Z",
            "2026-11-06T12:00:00.1234567890Z",
            "2026-11-06t12:00:00z",
            "0000-01-01T00:00:00Z",
        ] {
            assert!(Timestamp::parse(invalid).is_none(), "{invalid}");
        }
        let time = UNIX_EPOCH + Duration::from_secs(1_709_251_199);
        assert_eq!(
            Timestamp::from_system_time(time).unwrap().as_str(),
            "2024-02-29T23:59:59Z"
        );
        assert_eq!(
            Timestamp::from_system_time(UNIX_EPOCH).unwrap().as_str(),
            "1970-01-01T00:00:00Z"
        );
    }

    #[test]
    fn names_follow_v1_syntax() {
        assert!(WireName::parse("tesi.pdf").is_ok());
        assert!(WireName::parse("Ünïcødé ✓ …").is_ok());
        assert!(WireName::parse(&"é".repeat(127)).is_ok());
        assert_eq!(WireName::parse(&"é".repeat(128)), Err(NameError::TooLong));
        assert_eq!(WireName::parse(""), Err(NameError::Empty));
        assert_eq!(WireName::parse("."), Err(NameError::DotName));
        assert_eq!(WireName::parse(".."), Err(NameError::DotName));
        assert!(WireName::parse("...").is_ok());
        assert_eq!(WireName::parse("a/b"), Err(NameError::Separator));
        assert_eq!(WireName::parse("a\\b"), Err(NameError::Separator));
        assert_eq!(WireName::parse("a\0b"), Err(NameError::Control));
        assert_eq!(WireName::parse("a\u{7f}"), Err(NameError::Control));
        assert_eq!(WireName::parse("a\u{85}"), Err(NameError::Control));
        assert!(WireName::parse("x").unwrap().within(1));
        assert!(!WireName::parse("xy").unwrap().within(1));
    }
}
