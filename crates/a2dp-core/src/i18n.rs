//! Localized UI strings.
//!
//! This is a Rust port of the upstream `UiStrings` classes and their `.resx`
//! catalogs. The upstream code reads `CultureInfo.CurrentUICulture` and lets
//! `ResourceManager` resolve a satellite resource; this port takes an explicit
//! locale tag and embeds the catalogs, so the selected language is data rather
//! than process-wide mutable state.
//!
//! Lookup order matches `Resources.GetString(name, culture) ?? name`:
//!
//! 1. the selected catalog,
//! 2. the English catalog,
//! 3. the resource name itself.
//!
//! The upstream project ships a neutral `pt` catalog, so `pt-BR` and `pt-PT`
//! share it. Any other language falls back to English.
//!
//! Only the placeholders the catalogs use are supported: `{n}` and `{n:0}`.
//! `{{` and `}}` produce literal braces. This is enough for every upstream
//! string and avoids pulling in a full composite-formatting implementation.

use crate::state::{EnglishStateMessages, StateMessages};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use thiserror::Error;

const ENGLISH_CATALOG: &str = include_str!("../locales/en.json");
const PORTUGUESE_CATALOG: &str = include_str!("../locales/pt.json");

type Catalog = BTreeMap<String, String>;

/// A supported UI language.
///
/// The upstream application relies on the neutral `pt` resource for both
/// Portuguese regions, so there is no separate `pt-BR`/`pt-PT` catalog.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum Locale {
    /// English, the fallback for every unsupported language.
    #[default]
    English,
    /// Portuguese, shared by `pt`, `pt-BR`, and `pt-PT`.
    Portuguese,
}

impl Locale {
    /// Every supported locale.
    pub const ALL: [Self; 2] = [Self::English, Self::Portuguese];

    /// Resolves a BCP-47-like tag such as `en-US` or `pt-BR`.
    ///
    /// Only the language subtag is significant. Unsupported languages and empty
    /// tags resolve to English, matching the upstream neutral-resource
    /// fallback.
    pub fn from_tag(tag: &str) -> Self {
        let language = tag.split(['-', '_']).next().unwrap_or_default();

        if language.eq_ignore_ascii_case("pt") {
            Self::Portuguese
        } else {
            Self::English
        }
    }

    /// The neutral language tag used by the embedded catalog.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::English => "en",
            Self::Portuguese => "pt",
        }
    }
}

impl fmt::Display for Locale {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

macro_rules! ui_keys {
    ($($variant:ident),+ $(,)?) => {
        /// A resource name from the upstream `UiStrings.resx` catalogs.
        ///
        /// The variant name is also the resource name. Update-checker strings
        /// are intentionally absent because the feature is removed by ADR-0005.
        /// Keeping the set in an enum lets tests prove that every catalog has
        /// exactly the strings the application can request.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum UiKey {
            $($variant),+
        }

        impl UiKey {
            /// Every string the application can request.
            pub const ALL: &[Self] = &[$(Self::$variant),+];

            /// The upstream resource name.
            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$variant => stringify!($variant)),+
                }
            }
        }
    };
}

ui_keys! {
    // Core state messages.
    ReceiverDisabled,
    WaitingForSource,
    EnablingReceiver,
    OpeningConnection,
    BluetoothConnected,
    BluetoothConnectedMultiple,
    ConnectionLost,

    // Window and tray labels.
    Subtitle,
    SourceTooltip,
    Connect,
    ConnectNow,
    ConnectingButton,
    Disconnect,
    NotConnected,
    AutomaticSource,
    SourcesTitle,
    AutoConnectHint,
    AutoConnectOn,
    AutoConnectConnected,
    SourceNotDetected,
    Reconnect,
    Refresh,
    Diagnostics,
    CopyDiagnostics,
    StartWithWindows,
    HideToTray,
    SelectSource,
    Copied,
    CopyFailed,
    StartupTitle,
    Connected,
    Reconnecting,
    Disabled,
    PreparingConnection,
    WaitingForDevice,
    Open,
    Exit,
    StartupDisabled,
    StartupEnabled,
    StartupConfigurationFailed,
    NoDefaultOutput,
    NotifyConnected,
    NotifyConnectionLost,
    TrayDeviceHeader,
    TraySourcesHeader,
    TrayDeviceFormat,
    TrayNoDevice,
    TrayTooltipFormat,
    SourceTitle,
    PreferencesTitle,
    SourceLabel,
    OutputLabel,
}

/// A value substituted into a localized format string.
#[derive(Debug, Clone, Copy)]
pub enum FormatArg<'a> {
    /// A string such as a device name.
    Text(&'a str),
    /// A number such as the retry delay in seconds.
    Number(f64),
}

/// A failure while resolving a localized format string.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum FormatError {
    /// The template ended before a placeholder was closed.
    #[error("the format string ends inside a placeholder")]
    UnclosedBrace,

    /// A closing brace had no opening brace.
    #[error("the format string contains an unmatched closing brace")]
    UnmatchedBrace,

    /// The placeholder index was not a number.
    #[error("`{value}` is not a valid placeholder index")]
    InvalidIndex {
        /// The text that failed to parse.
        value: String,
    },

    /// The template requested an argument that was not supplied.
    #[error("the format string references argument {index}, but only {available} were supplied")]
    MissingArgument {
        /// The requested zero-based index.
        index: usize,
        /// The number of arguments supplied.
        available: usize,
    },

    /// The placeholder used a format the port does not implement.
    #[error("the format specifier `{specifier}` is not supported")]
    UnsupportedSpecifier {
        /// The unsupported format specifier.
        specifier: String,
    },
}

/// A failure while loading an embedded catalog.
#[derive(Debug, Error)]
pub enum I18nError {
    /// The embedded JSON is malformed or is not an object of strings.
    #[error("the embedded locale catalog for `{locale}` is invalid")]
    InvalidCatalog {
        /// The catalog that failed to load.
        locale: Locale,
        /// The underlying JSON error.
        #[source]
        source: serde_json::Error,
    },
}

/// Localized UI strings for one locale.
///
/// The catalogs are parsed once when the value is created and shared through
/// `Arc`, so cloning a `UiStrings` is cheap. The type is immutable and safe to
/// share with the UI, the worker, and the tray.
#[derive(Clone)]
pub struct UiStrings {
    locale: Locale,
    selected: Arc<Catalog>,
    english: Arc<Catalog>,
}

impl UiStrings {
    /// Loads the catalog for `locale`.
    pub fn load(locale: Locale) -> Result<Self, I18nError> {
        let english = Arc::new(parse_catalog(Locale::English, ENGLISH_CATALOG)?);
        let selected = if locale == Locale::English {
            Arc::clone(&english)
        } else {
            Arc::new(parse_catalog(locale, PORTUGUESE_CATALOG)?)
        };

        Ok(Self {
            locale,
            selected,
            english,
        })
    }

    /// Resolves a locale tag and loads its catalog.
    ///
    /// Unsupported tags resolve to English instead of failing.
    pub fn for_tag(tag: &str) -> Result<Self, I18nError> {
        Self::load(Locale::from_tag(tag))
    }

    /// Loads the English catalog.
    pub fn english() -> Result<Self, I18nError> {
        Self::load(Locale::English)
    }

    /// The selected locale.
    pub const fn locale(&self) -> Locale {
        self.locale
    }

    /// Returns the string for `key`, falling back to English and then the key
    /// name exactly as the upstream `ResourceManager` wrapper does.
    pub fn get(&self, key: UiKey) -> &str {
        self.lookup(key.as_str())
    }

    /// Formats the string for `key` with `arguments`.
    ///
    /// A missing key still resolves through [`Self::get`]; a missing argument
    /// or unsupported placeholder returns [`FormatError`].
    pub fn format(&self, key: UiKey, arguments: &[FormatArg<'_>]) -> Result<String, FormatError> {
        format_template(self.get(key), arguments)
    }

    fn lookup<'a>(&'a self, key: &'a str) -> &'a str {
        self.selected
            .get(key)
            .or_else(|| self.english.get(key))
            .map_or(key, String::as_str)
    }

    #[cfg(test)]
    fn from_catalogs(locale: Locale, selected: Arc<Catalog>, english: Arc<Catalog>) -> Self {
        Self {
            locale,
            selected,
            english,
        }
    }
}

impl fmt::Debug for UiStrings {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("UiStrings")
            .field("locale", &self.locale)
            .field("selected_keys", &self.selected.len())
            .field("english_keys", &self.english.len())
            .finish()
    }
}

impl StateMessages for UiStrings {
    fn receiver_disabled(&self) -> String {
        self.get(UiKey::ReceiverDisabled).to_owned()
    }

    fn waiting_for_source(&self) -> String {
        self.get(UiKey::WaitingForSource).to_owned()
    }

    fn enabling_receiver(&self) -> String {
        self.get(UiKey::EnablingReceiver).to_owned()
    }

    fn opening_connection(&self) -> String {
        self.get(UiKey::OpeningConnection).to_owned()
    }

    fn bluetooth_connected(&self) -> String {
        self.get(UiKey::BluetoothConnected).to_owned()
    }

    fn connection_lost(&self, delay_seconds: f64) -> String {
        self.format(UiKey::ConnectionLost, &[FormatArg::Number(delay_seconds)])
            .unwrap_or_else(|_| EnglishStateMessages.connection_lost(delay_seconds))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Placeholder {
    index: usize,
    specifier: Option<String>,
}

fn parse_catalog(locale: Locale, json: &str) -> Result<Catalog, I18nError> {
    serde_json::from_str(json).map_err(|source| I18nError::InvalidCatalog { locale, source })
}

fn parse_placeholders(template: &str) -> Result<Vec<Placeholder>, FormatError> {
    let mut placeholders = Vec::new();
    let mut characters = template.chars().peekable();

    while let Some(character) = characters.next() {
        match character {
            '{' => {
                if characters.peek() == Some(&'{') {
                    characters.next();
                    continue;
                }

                let mut body = String::new();
                let mut closed = false;
                for inner in characters.by_ref() {
                    if inner == '}' {
                        closed = true;
                        break;
                    }
                    body.push(inner);
                }

                if !closed {
                    return Err(FormatError::UnclosedBrace);
                }

                placeholders.push(parse_placeholder_body(&body)?);
            }
            '}' => {
                if characters.peek() == Some(&'}') {
                    characters.next();
                } else {
                    return Err(FormatError::UnmatchedBrace);
                }
            }
            _ => {}
        }
    }

    Ok(placeholders)
}

fn parse_placeholder_body(body: &str) -> Result<Placeholder, FormatError> {
    let (index_text, specifier) = match body.split_once(':') {
        Some((index, specifier)) => (index, Some(specifier.to_owned())),
        None => (body, None),
    };

    let index = index_text
        .trim()
        .parse::<usize>()
        .map_err(|_| FormatError::InvalidIndex {
            value: index_text.to_owned(),
        })?;

    if let Some(specifier) = &specifier
        && !matches!(specifier.as_str(), "" | "0")
    {
        return Err(FormatError::UnsupportedSpecifier {
            specifier: specifier.clone(),
        });
    }

    Ok(Placeholder { index, specifier })
}

fn format_template(template: &str, arguments: &[FormatArg<'_>]) -> Result<String, FormatError> {
    let placeholders = parse_placeholders(template)?;
    let mut placeholders = placeholders.into_iter();
    let mut output = String::with_capacity(template.len());
    let mut characters = template.chars().peekable();

    while let Some(character) = characters.next() {
        match character {
            '{' => {
                if characters.peek() == Some(&'{') {
                    characters.next();
                    output.push('{');
                    continue;
                }

                // The parser already validated the body; skip it here.
                for inner in characters.by_ref() {
                    if inner == '}' {
                        break;
                    }
                }

                let placeholder = placeholders
                    .next()
                    .expect("the parser found the same placeholders");
                output.push_str(&resolve_placeholder(&placeholder, arguments)?);
            }
            '}' => {
                if characters.peek() == Some(&'}') {
                    characters.next();
                }
                output.push('}');
            }
            _ => output.push(character),
        }
    }

    debug_assert!(placeholders.next().is_none());
    Ok(output)
}

fn resolve_placeholder(
    placeholder: &Placeholder,
    arguments: &[FormatArg<'_>],
) -> Result<String, FormatError> {
    let argument = arguments
        .get(placeholder.index)
        .ok_or(FormatError::MissingArgument {
            index: placeholder.index,
            available: arguments.len(),
        })?;

    match argument {
        FormatArg::Text(value) => Ok((*value).to_owned()),
        FormatArg::Number(value) => match placeholder.specifier.as_deref() {
            None | Some("") => Ok(format_number(*value)),
            Some("0") => Ok(format_number_rounded(*value)),
            Some(specifier) => Err(FormatError::UnsupportedSpecifier {
                specifier: specifier.to_owned(),
            }),
        },
    }
}

fn format_number(value: f64) -> String {
    // The catalogs use `{0}` for text; this general form matches .NET for the
    // whole and fractional delays the application can produce.
    value.to_string()
}

fn format_number_rounded(value: f64) -> String {
    // .NET's `0` custom format rounds halfway values away from zero and keeps
    // the sign of a negative value that rounds to zero (`-0.4` becomes `-0`).
    // `f64::round` uses the same midpoint rule, and `{:.0}` preserves `-0`.
    format!("{:.0}", value.round())
}

#[cfg(test)]
mod tests {
    use super::{
        ENGLISH_CATALOG, FormatArg, FormatError, I18nError, Locale, PORTUGUESE_CATALOG,
        Placeholder, UiKey, UiStrings, format_template, parse_catalog, parse_placeholders,
    };
    use crate::state::{EnglishStateMessages, StateMessages};
    use std::collections::{BTreeMap, BTreeSet, HashSet};
    use std::sync::Arc;

    fn parsed_catalogs() -> [(&'static str, BTreeMap<String, String>); 2] {
        [
            (
                "en",
                serde_json::from_str(ENGLISH_CATALOG).expect("English catalog is valid JSON"),
            ),
            (
                "pt",
                serde_json::from_str(PORTUGUESE_CATALOG).expect("Portuguese catalog is valid JSON"),
            ),
        ]
    }

    fn expected_placeholders(key: UiKey) -> Vec<(usize, Option<&'static str>)> {
        match key {
            UiKey::ConnectionLost => vec![(0, Some("0"))],
            UiKey::AutoConnectOn | UiKey::AutoConnectConnected => vec![(0, None)],
            UiKey::BluetoothConnectedMultiple | UiKey::TraySourcesHeader => vec![(0, None)],
            UiKey::NotifyConnected
            | UiKey::NotifyConnectionLost
            | UiKey::TrayDeviceHeader
            | UiKey::TrayTooltipFormat => vec![(0, None)],
            UiKey::TrayDeviceFormat => vec![(0, None), (1, None)],
            _ => Vec::new(),
        }
    }

    fn with_catalogs(selected: &[(&str, &str)], fallback: &[(&str, &str)]) -> UiStrings {
        let to_catalog = |entries: &[(&str, &str)]| {
            Arc::new(
                entries
                    .iter()
                    .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
                    .collect::<BTreeMap<_, _>>(),
            )
        };

        UiStrings::from_catalogs(
            Locale::Portuguese,
            to_catalog(selected),
            to_catalog(fallback),
        )
    }

    #[test]
    fn locale_tags_are_case_insensitive_and_ignore_the_region() {
        let cases = [
            ("en", Locale::English),
            ("en-US", Locale::English),
            ("EN-gb", Locale::English),
            ("pt", Locale::Portuguese),
            ("pt-BR", Locale::Portuguese),
            ("pt-PT", Locale::Portuguese),
            ("PT_br", Locale::Portuguese),
            ("fr-FR", Locale::English),
            ("", Locale::English),
        ];

        for (tag, expected) in cases {
            assert_eq!(Locale::from_tag(tag), expected, "{tag}");
        }

        assert_eq!(Locale::default(), Locale::English);
        assert_eq!(Locale::ALL.len(), 2);
        assert_eq!(Locale::English.as_str(), "en");
        assert_eq!(Locale::Portuguese.as_str(), "pt");
        assert_eq!(Locale::English.to_string(), "en");
        assert_eq!(Locale::Portuguese.to_string(), "pt");
    }

    #[test]
    fn catalogs_have_the_exact_key_set() {
        let expected: BTreeSet<&str> = UiKey::ALL.iter().map(|key| key.as_str()).collect();

        for (name, catalog) in parsed_catalogs() {
            let actual: BTreeSet<&str> = catalog.keys().map(String::as_str).collect();

            assert_eq!(actual, expected, "{name}");
            for (key, value) in &catalog {
                assert!(!value.is_empty(), "{name}.{key}");
            }
        }
    }

    #[test]
    fn ui_keys_are_unique() {
        let names: HashSet<&str> = UiKey::ALL.iter().map(|key| key.as_str()).collect();

        assert_eq!(names.len(), UiKey::ALL.len());
    }

    #[test]
    fn catalog_placeholders_are_supported_and_match() {
        for (name, catalog) in parsed_catalogs() {
            for &key in UiKey::ALL {
                let value = catalog.get(key.as_str()).expect("the key set was checked");
                let actual: Vec<(usize, Option<String>)> = parse_placeholders(value)
                    .unwrap_or_else(|error| panic!("{name}.{}: {error}", key.as_str()))
                    .into_iter()
                    .map(|placeholder| (placeholder.index, placeholder.specifier))
                    .collect();
                let expected: Vec<(usize, Option<String>)> = expected_placeholders(key)
                    .into_iter()
                    .map(|(index, specifier)| (index, specifier.map(str::to_owned)))
                    .collect();

                assert_eq!(actual, expected, "{name}.{}", key.as_str());
            }
        }
    }

    #[test]
    fn every_catalog_entry_formats() {
        for locale in Locale::ALL {
            let strings = UiStrings::load(locale).expect("embedded catalog");

            for &key in UiKey::ALL {
                let arguments: Vec<FormatArg<'_>> = expected_placeholders(key)
                    .into_iter()
                    .map(|(_, specifier)| match specifier {
                        Some("0") => FormatArg::Number(5.0),
                        _ => FormatArg::Text("device"),
                    })
                    .collect();

                let formatted = strings
                    .format(key, &arguments)
                    .unwrap_or_else(|error| panic!("{locale}.{}: {error}", key.as_str()));

                assert!(!formatted.is_empty(), "{locale}.{}", key.as_str());
                assert!(!formatted.contains(['{', '}']), "{locale}.{}", key.as_str());
            }
        }
    }

    #[test]
    fn every_key_has_a_value_in_every_catalog() {
        for locale in Locale::ALL {
            let strings = UiStrings::load(locale).expect("embedded catalog");

            for &key in UiKey::ALL {
                let value = strings.get(key);

                assert!(!value.is_empty(), "{locale} {key:?}");
            }
        }
    }

    #[test]
    fn loads_the_english_and_portuguese_catalogs() {
        let english = UiStrings::english().expect("English catalog");
        assert_eq!(english.locale(), Locale::English);
        assert_eq!(english.get(UiKey::ReceiverDisabled), "Receiver disabled.");
        assert_eq!(english.get(UiKey::Connect), "Connect");
        assert_eq!(english.get(UiKey::TrayTooltipFormat), "A2DP Receiver - {0}");

        let portuguese = UiStrings::load(Locale::Portuguese).expect("Portuguese catalog");
        assert_eq!(portuguese.locale(), Locale::Portuguese);
        assert_eq!(
            portuguese.get(UiKey::ReceiverDisabled),
            "Receptor desativado."
        );
        assert_eq!(portuguese.get(UiKey::Connect), "Conectar");
        assert_eq!(
            portuguese.get(UiKey::TrayTooltipFormat),
            "A2DP Receiver - {0}"
        );
    }

    #[test]
    fn portuguese_regions_share_the_neutral_catalog() {
        for tag in ["pt", "pt-BR", "pt-PT", "PT_br"] {
            let strings = UiStrings::for_tag(tag).expect("Portuguese catalog");

            assert_eq!(strings.locale(), Locale::Portuguese, "{tag}");
            assert_eq!(strings.receiver_disabled(), "Receptor desativado.", "{tag}");
        }
    }

    #[test]
    fn unsupported_languages_fall_back_to_english() {
        for tag in ["en-US", "en-GB", "fr-FR", "de", "es-ES", "", "zh-CN"] {
            let strings = UiStrings::for_tag(tag).expect("English catalog");

            assert_eq!(strings.locale(), Locale::English, "{tag}");
            assert_eq!(strings.receiver_disabled(), "Receiver disabled.", "{tag}");
        }
    }

    #[test]
    fn a_missing_selected_key_falls_back_to_english_then_to_the_key_name() {
        let strings = with_catalogs(
            &[("ReceiverDisabled", "PT disabled")],
            &[
                ("ReceiverDisabled", "EN disabled"),
                ("WaitingForSource", "EN waiting"),
            ],
        );

        assert_eq!(strings.get(UiKey::ReceiverDisabled), "PT disabled");
        assert_eq!(strings.get(UiKey::WaitingForSource), "EN waiting");
        assert_eq!(strings.get(UiKey::Connect), "Connect");
    }

    #[test]
    fn a_broken_selected_template_falls_back_to_the_hardcoded_english_message() {
        let strings = with_catalogs(
            &[("ConnectionLost", "broken {0:00}")],
            &[("ConnectionLost", "English fallback {0:0}")],
        );

        assert_eq!(
            strings.connection_lost(5.0),
            "Connection lost. Retrying in 5s."
        );
    }

    #[test]
    fn formats_text_arguments() {
        let english = UiStrings::english().expect("English catalog");
        let portuguese = UiStrings::load(Locale::Portuguese).expect("Portuguese catalog");

        assert_eq!(
            english
                .format(UiKey::NotifyConnected, &[FormatArg::Text("Pixel 9")])
                .expect("English format"),
            "Receiving audio from Pixel 9."
        );
        assert_eq!(
            portuguese
                .format(UiKey::NotifyConnected, &[FormatArg::Text("Pixel 9")])
                .expect("Portuguese format"),
            "Recebendo áudio de Pixel 9."
        );
        assert_eq!(
            english
                .format(UiKey::TrayDeviceHeader, &[FormatArg::Text("Pixel 9")])
                .expect("English format"),
            "Source: Pixel 9"
        );
        assert_eq!(
            portuguese
                .format(UiKey::TrayDeviceHeader, &[FormatArg::Text("Pixel 9")])
                .expect("Portuguese format"),
            "Origem: Pixel 9"
        );
        assert_eq!(
            english
                .format(UiKey::TrayTooltipFormat, &[FormatArg::Text("Connected")])
                .expect("English format"),
            "A2DP Receiver - Connected"
        );
    }

    #[test]
    fn formats_connection_delays_like_dotnet() {
        let english = UiStrings::english().expect("English catalog");
        let portuguese = UiStrings::load(Locale::Portuguese).expect("Portuguese catalog");
        let cases = [
            (0.0, "0"),
            (0.4, "0"),
            (0.5, "1"),
            (1.0, "1"),
            (1.5, "2"),
            (2.5, "3"),
            (4.5, "5"),
            (5.0, "5"),
            (10.0, "10"),
            (29.5, "30"),
            (30.0, "30"),
            (30.4, "30"),
        ];

        for (delay, rounded) in cases {
            assert_eq!(
                english
                    .format(UiKey::ConnectionLost, &[FormatArg::Number(delay)])
                    .expect("English format"),
                format!("Connection lost. Retrying in {rounded}s."),
                "{delay}"
            );
            assert_eq!(
                portuguese
                    .format(UiKey::ConnectionLost, &[FormatArg::Number(delay)])
                    .expect("Portuguese format"),
                format!("Conexão perdida. Nova tentativa em {rounded}s."),
                "{delay}"
            );
        }
    }

    #[test]
    fn the_english_catalog_matches_the_hardcoded_state_messages() {
        let strings = UiStrings::english().expect("English catalog");
        let fallback = EnglishStateMessages;

        assert_eq!(strings.receiver_disabled(), fallback.receiver_disabled());
        assert_eq!(strings.waiting_for_source(), fallback.waiting_for_source());
        assert_eq!(strings.enabling_receiver(), fallback.enabling_receiver());
        assert_eq!(strings.opening_connection(), fallback.opening_connection());
        assert_eq!(
            strings.bluetooth_connected(),
            fallback.bluetooth_connected()
        );

        for delay in [
            0.0, 0.4, 0.5, 1.0, 1.5, 2.5, 4.5, 5.0, 10.0, 29.5, 30.0, 30.4,
        ] {
            assert_eq!(
                strings.connection_lost(delay),
                fallback.connection_lost(delay),
                "{delay}"
            );
        }
    }

    #[test]
    fn the_portuguese_catalog_matches_the_upstream_resources() {
        let strings = UiStrings::load(Locale::Portuguese).expect("Portuguese catalog");

        assert_eq!(strings.receiver_disabled(), "Receptor desativado.");
        assert_eq!(
            strings.waiting_for_source(),
            "Aguardando uma fonte de áudio Bluetooth pareada."
        );
        assert_eq!(
            strings.enabling_receiver(),
            "Habilitando o receptor A2DP..."
        );
        assert_eq!(
            strings.opening_connection(),
            "Abrindo a conexão de áudio..."
        );
        assert_eq!(
            strings.bluetooth_connected(),
            "Áudio Bluetooth conectado à saída padrão do Windows."
        );
        assert_eq!(
            strings.connection_lost(5.0),
            "Conexão perdida. Nova tentativa em 5s."
        );
    }

    #[test]
    fn parses_placeholders_and_escaped_braces() {
        assert_eq!(
            parse_placeholders("a {{0}} {0} b {1:0} c }}").expect("valid placeholders"),
            vec![
                Placeholder {
                    index: 0,
                    specifier: None,
                },
                Placeholder {
                    index: 1,
                    specifier: Some("0".to_owned()),
                },
            ]
        );
    }

    #[test]
    fn escapes_braces_in_formatted_output() {
        assert_eq!(
            format_template("{{0}} {0} }}", &[FormatArg::Text("x")]).expect("format"),
            "{0} x }"
        );
    }

    #[test]
    fn text_arguments_ignore_a_numeric_specifier() {
        assert_eq!(
            format_template("{0:0}", &[FormatArg::Text("text")]).expect("format"),
            "text"
        );
    }

    #[test]
    fn numbers_without_a_specifier_use_the_general_format() {
        assert_eq!(
            format_template("{0}", &[FormatArg::Number(5.0)]).expect("format"),
            "5"
        );
        assert_eq!(
            format_template("{0}", &[FormatArg::Number(5.5)]).expect("format"),
            "5.5"
        );
    }

    #[test]
    fn reports_format_errors() {
        assert_eq!(format_template("{0", &[]), Err(FormatError::UnclosedBrace));
        assert_eq!(format_template("}", &[]), Err(FormatError::UnmatchedBrace));
        assert_eq!(
            format_template("{x}", &[]),
            Err(FormatError::InvalidIndex {
                value: "x".to_owned(),
            })
        );
        assert_eq!(
            format_template("{1}", &[FormatArg::Text("x")]),
            Err(FormatError::MissingArgument {
                index: 1,
                available: 1,
            })
        );
        assert_eq!(
            format_template("{0:00}", &[FormatArg::Number(1.0)]),
            Err(FormatError::UnsupportedSpecifier {
                specifier: "00".to_owned(),
            })
        );
    }

    #[test]
    fn an_invalid_catalog_reports_the_locale() {
        let error = parse_catalog(Locale::Portuguese, "{").expect_err("invalid JSON");

        assert!(matches!(
            &error,
            I18nError::InvalidCatalog {
                locale: Locale::Portuguese,
                ..
            }
        ));
        assert!(error.to_string().contains("`pt`"), "{error}");
    }

    #[test]
    fn ui_strings_is_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}

        assert_send_sync::<UiStrings>();
        assert_send_sync::<Locale>();
        assert_send_sync::<UiKey>();
    }
}
