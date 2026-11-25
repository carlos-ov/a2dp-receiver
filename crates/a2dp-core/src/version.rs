//! Application version parsing and ordering.
//!
//! This is a Rust port of `BluetoothAudioReceiver.Core.AppVersion` from the
//! upstream .NET project. The accepted shapes, the rejection rules, and the
//! ordering rules are intentionally identical:
//!
//! - three numeric core parts, each parsed like `int.TryParse` with
//!   `NumberStyles.None` (ASCII digits only, signed 32-bit range, no sign and
//!   no whitespace);
//! - an optional `v`/`V` prefix and build metadata after `+` are ignored;
//! - an optional prerelease label after the first `-`, with numeric identifiers
//!   that have leading zeros rejected;
//! - semver ordering: numeric prerelease identifiers rank below alphanumeric
//!   ones, a prerelease ranks below the same stable core, and a shorter
//!   identifier list ranks below a longer one when the shared identifiers are
//!   equal.
//!
//! .NET compares nonnumeric prerelease identifiers with `string.CompareOrdinal`,
//! which orders UTF-16 code units. Rust's `str` ordering is UTF-8 byte order, so
//! this module compares `encode_utf16` sequences instead. The two orders differ
//! for characters above U+FFFF, for example U+1F600 versus U+FFFD.
//!
//! The upstream API takes a nullable string. Rust's `&str` cannot be null;
//! callers that hold an `Option` use `option.and_then(AppVersion::try_parse)`.

use std::cmp::Ordering;
use std::error::Error;
use std::fmt;
use std::str::FromStr;

/// A parsed application version: a three-part numeric core plus an optional
/// prerelease label.
///
/// Build metadata is discarded during parsing because it does not participate
/// in ordering or equality.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct AppVersion {
    major: i32,
    minor: i32,
    patch: i32,
    pre_release: Option<String>,
}

impl AppVersion {
    /// Parses the shapes the release build produces: `v1.0.0`, `1.0.0`,
    /// `1.0.0+abc123`, and `1.0.0-continuous.7+abc123`.
    pub fn parse(text: &str) -> Result<Self, VersionError> {
        let candidate = text.trim();
        if candidate.is_empty() {
            return Err(VersionError);
        }

        let candidate = candidate
            .strip_prefix('v')
            .or_else(|| candidate.strip_prefix('V'))
            .unwrap_or(candidate);

        // Everything from the first `+` is build metadata and does not order.
        let candidate = candidate
            .split_once('+')
            .map_or(candidate, |(core, _metadata)| core);

        let (core, pre_release) = match candidate.split_once('-') {
            Some((core, label)) => {
                if label.is_empty() || !is_valid_pre_release(label) {
                    return Err(VersionError);
                }
                (core, Some(label))
            }
            None => (candidate, None),
        };

        let mut parts = core.split('.');
        let major = parts.next().and_then(parse_number).ok_or(VersionError)?;
        let minor = parts.next().and_then(parse_number).ok_or(VersionError)?;
        let patch = parts.next().and_then(parse_number).ok_or(VersionError)?;
        if parts.next().is_some() {
            return Err(VersionError);
        }

        Ok(Self {
            major,
            minor,
            patch,
            pre_release: pre_release.map(str::to_owned),
        })
    }

    /// Returns the parsed version, or `None` when the text is not valid.
    pub fn try_parse(text: &str) -> Option<Self> {
        Self::parse(text).ok()
    }

    /// The major component.
    pub const fn major(&self) -> i32 {
        self.major
    }

    /// The minor component.
    pub const fn minor(&self) -> i32 {
        self.minor
    }

    /// The patch component.
    pub const fn patch(&self) -> i32 {
        self.patch
    }

    /// The label after the first hyphen, for example `continuous.7`.
    pub fn pre_release(&self) -> Option<&str> {
        self.pre_release.as_deref()
    }

    /// Compares against an optional version. `None` ranks below every version,
    /// matching the upstream `CompareTo(null)` result of `1`.
    pub fn compare_to(&self, other: Option<&Self>) -> Ordering {
        let Some(other) = other else {
            return Ordering::Greater;
        };

        self.major
            .cmp(&other.major)
            .then_with(|| self.minor.cmp(&other.minor))
            .then_with(|| self.patch.cmp(&other.patch))
            .then_with(|| {
                compare_pre_release(self.pre_release.as_deref(), other.pre_release.as_deref())
            })
    }

    /// Whether this version ranks above `other`; `None` is always older.
    pub fn is_newer_than(&self, other: Option<&Self>) -> bool {
        self.compare_to(other) == Ordering::Greater
    }
}

impl FromStr for AppVersion {
    type Err = VersionError;

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        Self::parse(text)
    }
}

impl Ord for AppVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        self.compare_to(Some(other))
    }
}

impl PartialOrd for AppVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

impl fmt::Display for AppVersion {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if let Some(pre_release) = &self.pre_release {
            write!(formatter, "-{pre_release}")?;
        }
        Ok(())
    }
}

/// The error returned when a string is not a valid application version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionError;

impl fmt::Display for VersionError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("invalid application version")
    }
}

impl Error for VersionError {}

/// Mirrors `int.TryParse(text, NumberStyles.None, CultureInfo.InvariantCulture)`:
/// only ASCII digits, no sign, no whitespace, and no value outside `i32`.
fn parse_number(text: &str) -> Option<i32> {
    if text.is_empty() || !text.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }

    text.parse().ok()
}

/// SemVer forbids leading zeros on numeric identifiers: `01` would compare equal
/// to `1` while remaining a different record, which breaks ordering.
fn is_valid_pre_release(pre_release: &str) -> bool {
    pre_release.split('.').all(|identifier| {
        !(identifier.len() > 1
            && identifier.starts_with('0')
            && identifier.bytes().all(|byte| byte.is_ascii_digit()))
    })
}

fn compare_pre_release(left: Option<&str>, right: Option<&str>) -> Ordering {
    match (left, right) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(left), Some(right)) => {
            let left_parts: Vec<&str> = left.split('.').collect();
            let right_parts: Vec<&str> = right.split('.').collect();

            for (left_part, right_part) in left_parts.iter().zip(right_parts.iter()) {
                let ordering = match (parse_number(left_part), parse_number(right_part)) {
                    (Some(left_number), Some(right_number)) => left_number.cmp(&right_number),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                    (None, None) => compare_ordinal_utf16(left_part, right_part),
                };

                if ordering != Ordering::Equal {
                    return ordering;
                }
            }

            left_parts.len().cmp(&right_parts.len())
        }
    }
}

/// `string.CompareOrdinal` orders UTF-16 code units, not Unicode scalar values.
fn compare_ordinal_utf16(left: &str, right: &str) -> Ordering {
    left.encode_utf16().cmp(right.encode_utf16())
}

#[cfg(test)]
mod tests {
    use super::{AppVersion, VersionError};
    use std::cmp::Ordering;

    fn parse(text: &str) -> AppVersion {
        match AppVersion::parse(text) {
            Ok(version) => version,
            Err(error) => panic!("'{text}' should parse: {error}"),
        }
    }

    #[test]
    fn parses_every_shape_the_build_produces() {
        let cases = [
            ("v1.0.0", 1, 0, 0, None),
            ("1.0.0", 1, 0, 0, None),
            ("  V2.10.3  ", 2, 10, 3, None),
            ("1.0.0+abc123def456", 1, 0, 0, None),
            (
                "1.0.0-continuous.7+abc123def456",
                1,
                0,
                0,
                Some("continuous.7"),
            ),
            ("1.0.0-continuous.7", 1, 0, 0, Some("continuous.7")),
        ];

        for (text, major, minor, patch, pre_release) in cases {
            let version = parse(text);
            assert_eq!(version.major(), major, "{text}");
            assert_eq!(version.minor(), minor, "{text}");
            assert_eq!(version.patch(), patch, "{text}");
            assert_eq!(version.pre_release(), pre_release, "{text}");
        }
    }

    #[test]
    fn rejects_what_it_cannot_understand() {
        // The upstream test also covers a null string. Rust's `&str` cannot be
        // null; callers that hold an Option use `and_then(AppVersion::try_parse)`.
        let cases = [
            "",
            "   ",
            "1.0",
            "1.0.0.0",
            "continuous",
            "1.0.x",
            "-1.0.0",
            "1.0.0-",
            "+1.0.0",
            "1.0.0-01",
            "1.0.0-continuous.07",
        ];

        for text in cases {
            assert_eq!(
                AppVersion::try_parse(text),
                None,
                "{text:?} should be rejected"
            );
        }
    }

    #[test]
    fn orders_on_the_numeric_core() {
        let cases = [("2.0.0", "1.9.9"), ("1.1.0", "1.0.9"), ("1.0.1", "1.0.0")];

        for (newer, older) in cases {
            assert!(
                parse(newer).is_newer_than(Some(&parse(older))),
                "{newer} should be newer than {older}"
            );
            assert!(
                !parse(older).is_newer_than(Some(&parse(newer))),
                "{older} should not be newer than {newer}"
            );
        }
    }

    #[test]
    fn a_stable_release_outranks_the_continuous_build_of_the_same_core() {
        let stable = parse("1.0.0");
        let continuous = parse("1.0.0-continuous.7+abc123");

        assert!(stable.is_newer_than(Some(&continuous)));
        assert!(!continuous.is_newer_than(Some(&stable)));
    }

    #[test]
    fn continuous_builds_order_by_their_run_number() {
        assert!(parse("1.0.0-continuous.10").is_newer_than(Some(&parse("1.0.0-continuous.7"))));
    }

    #[test]
    fn pre_release_identifiers_order_by_semver_rules() {
        let cases = [
            ("1.0.0-1", "1.0.0-alpha"),
            ("1.0.0-2", "1.0.0-10"),
            ("1.0.0-alpha", "1.0.0-alpha.1"),
            ("1.0.0-alpha.beta", "1.0.0-alpha.beta.1"),
            ("1.0.0-alpha", "1.0.0-beta"),
        ];

        for (lower, higher) in cases {
            assert_eq!(
                parse(lower).cmp(&parse(higher)),
                Ordering::Less,
                "{lower} should rank below {higher}"
            );
            assert_eq!(parse(higher).cmp(&parse(lower)), Ordering::Greater);
            assert!(parse(higher).is_newer_than(Some(&parse(lower))));
            assert!(!parse(lower).is_newer_than(Some(&parse(higher))));
        }
    }

    #[test]
    fn build_metadata_does_not_affect_ordering() {
        let left = parse("1.0.0+aaa");
        let right = parse("1.0.0+bbb");

        assert_eq!(left.cmp(&right), Ordering::Equal);
        assert_eq!(left, right);
        assert!(!left.is_newer_than(Some(&right)));
    }

    #[test]
    fn is_newer_than_none_is_true() {
        let version = parse("1.0.0");

        assert!(version.is_newer_than(None));
        assert_eq!(version.compare_to(None), Ordering::Greater);
    }

    #[test]
    fn to_string_drops_the_prefix_and_the_metadata() {
        let cases = [
            ("1.0.0", "1.0.0"),
            ("v1.2.3", "1.2.3"),
            ("1.0.0-continuous.7+abc", "1.0.0-continuous.7"),
        ];

        for (text, expected) in cases {
            assert_eq!(parse(text).to_string(), expected, "{text}");
        }
    }

    #[test]
    fn non_ascii_identifiers_use_utf16_ordinal_ordering() {
        // U+FFFD is 0xFFFD in UTF-16 and ranks above the surrogate pair for
        // U+1F600. UTF-8 byte order would rank them the other way around.
        let bmp = parse("1.0.0-\u{FFFD}");
        let astral = parse("1.0.0-\u{1F600}");

        assert!(bmp > astral);
        assert!(bmp.is_newer_than(Some(&astral)));
    }

    #[test]
    fn numeric_core_accepts_leading_zeros_like_int_try_parse() {
        let version = parse("01.002.0003");

        assert_eq!(version.major(), 1);
        assert_eq!(version.minor(), 2);
        assert_eq!(version.patch(), 3);
        assert_eq!(version.to_string(), "1.2.3");
    }

    #[test]
    fn numeric_core_matches_the_signed_32_bit_range() {
        assert!(AppVersion::try_parse("2147483647.0.0").is_some());
        assert!(AppVersion::try_parse("2147483648.0.0").is_none());
        assert!(AppVersion::try_parse("1.0.-1").is_none());
    }

    #[test]
    fn a_trailing_dot_in_the_pre_release_is_accepted_for_upstream_parity() {
        // Upstream only rejects an entirely empty prerelease label; an empty
        // identifier after a trailing dot is accepted and ranks above the
        // shorter list. Kept as-is so the port does not change behavior.
        let with_empty_identifier = parse("1.0.0-alpha.");

        assert_eq!(with_empty_identifier.pre_release(), Some("alpha."));
        assert!(with_empty_identifier.is_newer_than(Some(&parse("1.0.0-alpha"))));
    }

    #[test]
    fn display_round_trips_for_generated_versions() {
        let pre_releases = [
            None,
            Some("continuous.7"),
            Some("alpha"),
            Some("alpha.beta.1"),
            Some("0"),
        ];

        for major in 0..3 {
            for minor in 0..3 {
                for patch in 0..3 {
                    for pre_release in pre_releases {
                        let text = match pre_release {
                            Some(label) => format!("{major}.{minor}.{patch}-{label}"),
                            None => format!("{major}.{minor}.{patch}"),
                        };
                        let version = parse(&text);

                        assert_eq!(version.to_string(), text);
                        assert_eq!(parse(&version.to_string()), version);
                    }
                }
            }
        }
    }

    #[test]
    fn ordering_is_antisymmetric_on_a_sample() {
        let versions = [
            parse("0.0.0"),
            parse("1.0.0-1"),
            parse("1.0.0-alpha"),
            parse("1.0.0-alpha.1"),
            parse("1.0.0-beta"),
            parse("1.0.0"),
            parse("1.0.1"),
            parse("2.0.0-continuous.7"),
        ];

        for left in &versions {
            assert_eq!(left.cmp(left), Ordering::Equal);
            for right in &versions {
                assert_eq!(left.cmp(right), right.cmp(left).reverse());
            }
        }
    }

    #[test]
    fn the_error_is_displayable() {
        assert_eq!(VersionError.to_string(), "invalid application version");
    }
}
