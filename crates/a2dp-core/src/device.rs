//! Bluetooth source records and the ID-keyed catalog.
//!
//! This is a Rust port of `BluetoothAudioReceiver.App.DeviceRecord` and the
//! `_devices` dictionary in `BluetoothAudioController`. The upstream controller
//! keeps a `Dictionary<string, DeviceRecord>` keyed by the ordinal device ID and
//! exposes `Devices` ordered by `StringComparer.CurrentCultureIgnoreCase`.
//!
//! The catalog keeps the same ID-keyed replacement and removal semantics. The
//! sort is a Unicode case- and diacritic-insensitive approximation of the
//! culture-aware comparer: full ICU collation is intentionally not implemented.
//! It folds the Latin diacritics and common ligatures the supported languages
//! use, and the difference is recorded in `docs/PARITY.md`.

use std::collections::BTreeMap;
use unicode_normalization::UnicodeNormalization;
use unicode_normalization::char::is_combining_mark;

/// One discovered Bluetooth audio source.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DeviceRecord {
    id: String,
    name: String,
}

impl DeviceRecord {
    /// Creates a record from the Windows device ID and display name.
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
        }
    }

    /// The Windows device ID used as the catalog key.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The display name shown in the source list.
    pub fn name(&self) -> &str {
        &self.name
    }
}

/// An ID-keyed collection of discovered sources.
///
/// Inserting a record with an existing ID replaces the previous record, and IDs
/// are compared ordinally, matching the upstream dictionary. The catalog does
/// not sort on every watcher update; [`Self::sorted`] returns a sorted snapshot
/// when the UI needs one.
#[derive(Debug, Clone, Default)]
pub struct DeviceCatalog {
    records: BTreeMap<String, DeviceRecord>,
}

impl DeviceCatalog {
    /// Creates an empty catalog.
    pub fn new() -> Self {
        Self::default()
    }

    /// The number of records.
    pub fn len(&self) -> usize {
        self.records.len()
    }

    /// Whether the catalog is empty.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// Returns the record with the exact ordinal `id`.
    pub fn get(&self, id: &str) -> Option<&DeviceRecord> {
        self.records.get(id)
    }

    /// Whether the catalog contains the exact ordinal `id`.
    pub fn contains(&self, id: &str) -> bool {
        self.records.contains_key(id)
    }

    /// Inserts or replaces a record and returns the previous value.
    pub fn upsert(&mut self, record: DeviceRecord) -> Option<DeviceRecord> {
        self.records.insert(record.id.clone(), record)
    }

    /// Removes and returns the record with the exact ordinal `id`.
    pub fn remove(&mut self, id: &str) -> Option<DeviceRecord> {
        self.records.remove(id)
    }

    /// Removes every record.
    pub fn clear(&mut self) {
        self.records.clear();
    }

    /// Iterates over the records in ordinal ID order.
    pub fn iter(&self) -> impl Iterator<Item = &DeviceRecord> {
        self.records.values()
    }

    /// Returns a snapshot sorted by display name.
    ///
    /// The comparison is case- and diacritic-insensitive and falls back to the
    /// original name and then the ID, so the order is deterministic. This
    /// approximates the upstream `CurrentCultureIgnoreCase` sort for the
    /// languages the application supports.
    pub fn sorted(&self) -> Vec<DeviceRecord> {
        let mut records: Vec<DeviceRecord> = self.records.values().cloned().collect();
        records.sort_by_cached_key(|record| {
            (
                sort_key(&record.name),
                record.name.clone(),
                record.id.clone(),
            )
        });
        records
    }
}

impl FromIterator<DeviceRecord> for DeviceCatalog {
    fn from_iter<T: IntoIterator<Item = DeviceRecord>>(iter: T) -> Self {
        let mut catalog = Self::new();
        for record in iter {
            catalog.upsert(record);
        }
        catalog
    }
}

fn sort_key(name: &str) -> String {
    let mut key = String::with_capacity(name.len());

    for character in name
        .nfd()
        .filter(|character| !is_combining_mark(*character))
        .flat_map(char::to_lowercase)
    {
        match character {
            'æ' => key.push_str("ae"),
            'œ' => key.push_str("oe"),
            'ß' => key.push_str("ss"),
            'ø' => key.push('o'),
            'ł' => key.push('l'),
            'đ' | 'ð' => key.push('d'),
            // .NET's collation treats the dotless i as a secondary variant at
            // the end of the i group. The sentinel keeps that position without
            // pulling in a full collation library.
            'ı' => key.push_str("i\u{E000}"),
            'ĳ' => key.push_str("ij"),
            _ => key.push(character),
        }
    }

    key
}

#[cfg(test)]
mod tests {
    use super::{DeviceCatalog, DeviceRecord, sort_key};

    fn record(id: &str, name: &str) -> DeviceRecord {
        DeviceRecord::new(id, name)
    }

    #[test]
    fn new_preserves_the_id_and_name() {
        let record = DeviceRecord::new("id", "Phone");

        assert_eq!(record.id(), "id");
        assert_eq!(record.name(), "Phone");
    }

    #[test]
    fn records_are_equal_by_value() {
        assert_eq!(record("a", "A"), record("a", "A"));
        assert_ne!(record("a", "A"), record("b", "A"));
        assert_ne!(record("a", "A"), record("a", "B"));
    }

    #[test]
    fn upsert_replaces_the_record_with_the_same_id() {
        let mut catalog = DeviceCatalog::new();

        assert_eq!(catalog.upsert(record("id", "Old")), None);
        assert_eq!(
            catalog.upsert(record("id", "New")),
            Some(record("id", "Old"))
        );

        assert_eq!(catalog.len(), 1);
        assert_eq!(catalog.get("id"), Some(&record("id", "New")));
    }

    #[test]
    fn ids_are_compared_ordinally() {
        let mut catalog = DeviceCatalog::new();
        catalog.upsert(record("ID", "Upper"));
        catalog.upsert(record("id", "Lower"));

        assert_eq!(catalog.len(), 2);
        assert_eq!(catalog.get("ID"), Some(&record("ID", "Upper")));
        assert_eq!(catalog.get("id"), Some(&record("id", "Lower")));
        assert!(!catalog.contains("Id"));
    }

    #[test]
    fn remove_returns_the_record_and_ignores_unknown_ids() {
        let mut catalog = DeviceCatalog::new();
        catalog.upsert(record("id", "Phone"));

        assert_eq!(catalog.remove("missing"), None);
        assert_eq!(catalog.remove("id"), Some(record("id", "Phone")));
        assert!(catalog.is_empty());
    }

    #[test]
    fn from_iter_replaces_duplicate_ids() {
        let catalog: DeviceCatalog = [record("id", "Old"), record("id", "New")]
            .into_iter()
            .collect();

        assert_eq!(catalog.len(), 1);
        assert_eq!(catalog.get("id"), Some(&record("id", "New")));
    }

    #[test]
    fn clear_removes_every_record() {
        let mut catalog: DeviceCatalog = [record("a", "A"), record("b", "B")].into_iter().collect();

        catalog.clear();

        assert!(catalog.is_empty());
        assert_eq!(catalog.sorted(), Vec::new());
    }

    #[test]
    fn iterates_in_ordinal_id_order() {
        let catalog: DeviceCatalog = [record("b", "B"), record("a", "A")].into_iter().collect();

        let ids: Vec<&str> = catalog.iter().map(DeviceRecord::id).collect();

        assert_eq!(ids, vec!["a", "b"]);
    }

    #[test]
    fn sorted_is_case_insensitive() {
        let catalog: DeviceCatalog = [
            record("1", "zeta"),
            record("2", "Alpha"),
            record("3", "beta"),
        ]
        .into_iter()
        .collect();

        assert_eq!(
            catalog.sorted(),
            vec![
                record("2", "Alpha"),
                record("3", "beta"),
                record("1", "zeta"),
            ]
        );
    }

    #[test]
    fn sorted_ignores_diacritics() {
        let catalog: DeviceCatalog = [
            record("1", "Zulu"),
            record("2", "Ávila"),
            record("3", "Belo"),
        ]
        .into_iter()
        .collect();

        assert_eq!(
            catalog.sorted(),
            vec![
                record("2", "Ávila"),
                record("3", "Belo"),
                record("1", "Zulu"),
            ]
        );
    }

    #[test]
    fn sorted_handles_portuguese_accents() {
        let catalog: DeviceCatalog = [
            record("1", "Zumbido"),
            record("2", "Áudio"),
            record("3", "Coração"),
            record("4", "Ação"),
        ]
        .into_iter()
        .collect();

        assert_eq!(
            catalog.sorted(),
            vec![
                record("4", "Ação"),
                record("2", "Áudio"),
                record("3", "Coração"),
                record("1", "Zumbido"),
            ]
        );
    }

    #[test]
    fn sorted_folds_common_ligatures() {
        let catalog: DeviceCatalog = [
            record("1", "Zulu"),
            record("2", "Æther"),
            record("3", "Oresund"),
        ]
        .into_iter()
        .collect();

        assert_eq!(
            catalog.sorted(),
            vec![
                record("2", "Æther"),
                record("3", "Oresund"),
                record("1", "Zulu"),
            ]
        );
    }

    #[test]
    fn sorted_ties_break_by_name_then_id() {
        let catalog: DeviceCatalog = [
            record("b", "Phone"),
            record("a", "Phone"),
            record("c", "phone"),
        ]
        .into_iter()
        .collect();

        assert_eq!(
            catalog.sorted(),
            vec![
                record("a", "Phone"),
                record("b", "Phone"),
                record("c", "phone"),
            ]
        );
    }

    #[test]
    fn sorted_returns_a_snapshot() {
        let mut catalog: DeviceCatalog = [record("1", "Alpha")].into_iter().collect();

        let snapshot = catalog.sorted();
        catalog.upsert(record("2", "Beta"));

        assert_eq!(snapshot, vec![record("1", "Alpha")]);
    }

    #[test]
    fn sorted_keeps_thorn_after_latin_letters() {
        let catalog: DeviceCatalog = [record("1", "Þingvellir"), record("2", "Zulu")]
            .into_iter()
            .collect();

        assert_eq!(
            catalog.sorted(),
            vec![record("2", "Zulu"), record("1", "Þingvellir")]
        );
    }

    #[test]
    fn sorted_keeps_dotless_i_at_the_end_of_the_i_group() {
        let catalog: DeviceCatalog = [
            record("1", "ıphone"),
            record("2", "Istanbul"),
            record("3", "iphone"),
        ]
        .into_iter()
        .collect();

        assert_eq!(
            catalog.sorted(),
            vec![
                record("3", "iphone"),
                record("2", "Istanbul"),
                record("1", "ıphone"),
            ]
        );
    }

    #[test]
    fn sort_key_folds_case_diacritics_and_ligatures() {
        assert_eq!(sort_key("ÁÀÂÃÄÅ"), "aaaaaa");
        assert_eq!(sort_key("ÉÈÊË"), "eeee");
        assert_eq!(sort_key("Ç"), "c");
        assert_eq!(sort_key("Æther"), "aether");
        assert_eq!(sort_key("Œuvre"), "oeuvre");
        assert_eq!(sort_key("Straße"), "strasse");
        assert_eq!(sort_key("Øresund"), "oresund");
        assert_eq!(sort_key("Łódź"), "lodz");
        assert_eq!(sort_key("Đorđe"), "dorde");
        assert_eq!(sort_key("Þingvellir"), "þingvellir");
        assert_eq!(sort_key("İstanbul"), "istanbul");
        assert_eq!(sort_key("ıphone"), "i\u{E000}phone");
        assert_eq!(sort_key("Ĳsselmeer"), "ijsselmeer");
        assert_eq!(sort_key(""), "");
    }
}
