//! Application settings and their JSON persistence.
//!
//! This started as a Rust port of `BluetoothAudioReceiver.Core.AppSettings` and
//! `SettingsStore` from the upstream .NET project. The single-target schema was
//! extended for multiple simultaneous sources by ADR-0010.
//!
//! The behavior that matters is preserved:
//!
//! - the upstream field names `TargetDeviceId` and `TargetDeviceName` are still
//!   read and migrated into the saved-source list;
//! - unknown fields are ignored, so an upstream file still loads;
//! - a missing file, invalid JSON, or an unreadable file returns defaults and
//!   records a diagnostic (a missing file is not an error);
//! - a JSON `null` returns defaults without a diagnostic, matching the upstream
//!   `DeserializeAsync<AppSettings>` null result;
//! - writes go to `settings.json.tmp`, are flushed and synced, then replace the
//!   destination with an atomic rename; a failed write removes the temporary
//!   file;
//! - concurrent loads and saves are serialized.
//!
//! The update-related fields (`UpdateNotificationsEnabled`,
//! `LastUpdateCheckUtc`, and `DismissedUpdateVersion`) are removed by ADR-0005.
//! They are unknown fields now and are ignored on load.
//!
//! The store is synchronous. The application calls it from the worker or another
//! background thread so file I/O never runs on the UI thread.

use crate::device::DeviceRecord;
use crate::diagnostics::DiagnosticsSink;
use serde::de::{IgnoredAny, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use thiserror::Error;

/// One source remembered across launches.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavedDevice {
    /// The Windows device ID.
    #[serde(rename = "Id", default)]
    pub id: String,

    /// The display name remembered when the source was last seen.
    #[serde(rename = "Name", default)]
    pub name: String,
}

impl SavedDevice {
    /// Creates a saved source.
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
        }
    }

    /// Converts the entry back into a source record.
    pub fn record(&self) -> DeviceRecord {
        DeviceRecord::new(&self.id, &self.name)
    }
}

/// The persisted application settings.
///
/// `SavedDevices` is the list the window shows even when Windows has not
/// enumerated a source. `LastDeviceId` is the only source that connects
/// automatically; every other saved source waits for an explicit action
/// (ADR-0010).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct AppSettings {
    /// Every source the user has connected or selected.
    #[serde(rename = "SavedDevices")]
    pub saved_devices: Vec<SavedDevice>,

    /// The source that reconnects automatically.
    #[serde(rename = "LastDeviceId")]
    pub last_device_id: Option<String>,
}

impl AppSettings {
    /// Remembers `device` and makes it the source that reconnects automatically.
    ///
    /// An existing entry with the same ID keeps its position and receives the
    /// latest display name.
    pub fn remember_device(&mut self, device: &DeviceRecord) {
        let id = device.id().trim();
        if id.is_empty() {
            return;
        }

        let name = device.name().trim();
        let name = if name.is_empty() { id } else { name };

        if let Some(existing) = self.saved_devices.iter_mut().find(|saved| saved.id == id) {
            existing.name = name.to_owned();
        } else {
            self.saved_devices
                .push(SavedDevice::new(id, name.to_owned()));
        }

        self.last_device_id = Some(id.to_owned());
    }

    /// Returns the saved entry for `id`, if any.
    pub fn saved_device(&self, id: &str) -> Option<&SavedDevice> {
        self.saved_devices.iter().find(|saved| saved.id == id)
    }

    /// Returns the source that reconnects automatically.
    pub fn last_device(&self) -> Option<&SavedDevice> {
        let id = self.last_device_id.as_deref()?;
        self.saved_device(id)
    }

    /// Stops automatic reconnection when `id` was the last source.
    ///
    /// The entry stays saved so the user can connect it again.
    pub fn clear_last_device(&mut self, id: &str) {
        if self.last_device_id.as_deref() == Some(id) {
            self.last_device_id = None;
        }
    }
}

impl<'de> Deserialize<'de> for AppSettings {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        struct AppSettingsVisitor;

        impl<'de> Visitor<'de> for AppSettingsVisitor {
            type Value = AppSettings;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a settings object")
            }

            fn visit_map<A>(self, mut map: A) -> Result<Self::Value, A::Error>
            where
                A: MapAccess<'de>,
            {
                // System.Text.Json keeps the last value for a duplicate property.
                // Option<Option<T>> distinguishes "absent" from "present but null".
                let mut saved_devices: Option<Option<Vec<SavedDevice>>> = None;
                let mut last_device_id: Option<Option<String>> = None;
                let mut legacy_device_id: Option<Option<String>> = None;
                let mut legacy_device_name: Option<Option<String>> = None;

                while let Some(key) = map.next_key::<String>()? {
                    match key.as_str() {
                        "SavedDevices" => {
                            saved_devices = Some(map.next_value::<Option<Vec<SavedDevice>>>()?);
                        }
                        "LastDeviceId" => {
                            last_device_id = Some(map.next_value::<Option<String>>()?);
                        }
                        "TargetDeviceId" => {
                            legacy_device_id = Some(map.next_value::<Option<String>>()?);
                        }
                        "TargetDeviceName" => {
                            legacy_device_name = Some(map.next_value::<Option<String>>()?);
                        }
                        _ => {
                            map.next_value::<IgnoredAny>()?;
                        }
                    }
                }

                let legacy_id = legacy_device_id
                    .flatten()
                    .map(|id| id.trim().to_owned())
                    .filter(|id| !id.is_empty());
                let legacy_name = legacy_device_name
                    .flatten()
                    .map(|name| name.trim().to_owned())
                    .filter(|name| !name.is_empty());

                let has_saved_devices = saved_devices.is_some();
                let mut devices = match saved_devices {
                    Some(Some(devices)) => normalize_saved_devices(devices),
                    Some(None) | None => Vec::new(),
                };

                // A file written by the single-target version has no
                // `SavedDevices`; migrate its target into the list.
                if !has_saved_devices && let Some(id) = &legacy_id {
                    devices.push(SavedDevice::new(
                        id,
                        legacy_name.clone().unwrap_or_else(|| id.clone()),
                    ));
                }

                let last = match last_device_id {
                    Some(value) => value,
                    None => legacy_id.clone(),
                }
                .map(|id| id.trim().to_owned())
                .filter(|id| !id.is_empty());

                // Keep the invariant that the automatic source is in the list.
                if let Some(id) = &last
                    && !devices.iter().any(|saved| saved.id == *id)
                {
                    devices.push(SavedDevice::new(id.clone(), id.clone()));
                }

                Ok(AppSettings {
                    saved_devices: devices,
                    last_device_id: last,
                })
            }
        }

        // `deserialize_map` rejects arrays and other non-object shapes. A derived
        // struct would accept a JSON array as a positional field list.
        deserializer.deserialize_map(AppSettingsVisitor)
    }
}

fn normalize_saved_devices(devices: Vec<SavedDevice>) -> Vec<SavedDevice> {
    let mut normalized: Vec<SavedDevice> = Vec::with_capacity(devices.len());

    for device in devices {
        let id = device.id.trim();
        if id.is_empty() {
            continue;
        }
        let name = device.name.trim();
        let name = if name.is_empty() { id } else { name };

        if let Some(existing) = normalized.iter_mut().find(|saved| saved.id == id) {
            existing.name = name.to_owned();
        } else {
            normalized.push(SavedDevice::new(id, name.to_owned()));
        }
    }

    normalized
}

/// A failure while writing the settings file.
#[derive(Debug, Error)]
pub enum SettingsError {
    /// The configured path has no parent directory, so there is nowhere to
    /// create the temporary file.
    #[error("the settings path does not contain a directory")]
    MissingDirectory,

    /// Creating the directory, writing the temporary file, or replacing the
    /// destination failed.
    #[error("could not write the settings file: {0}")]
    Io(#[from] io::Error),

    /// Serializing the settings failed.
    #[error("could not serialize the settings file: {0}")]
    Serialize(#[from] serde_json::Error),
}

/// Reads and writes [`AppSettings`] as JSON.
pub struct SettingsStore {
    path: PathBuf,
    diagnostics: Arc<dyn DiagnosticsSink>,
    gate: Mutex<()>,
}

impl SettingsStore {
    /// Creates a store for `path`.
    ///
    /// The directory is created on the first save, not here, matching the
    /// upstream store.
    pub fn new(path: impl Into<PathBuf>, diagnostics: Arc<dyn DiagnosticsSink>) -> Self {
        Self {
            path: path.into(),
            diagnostics,
            gate: Mutex::new(()),
        }
    }

    /// The file this store reads and writes.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Loads the settings, falling back to defaults on any recoverable error.
    ///
    /// A missing file and a directory at the settings path are the first-run
    /// case and are not reported, matching `File.Exists`. Invalid JSON, an
    /// unreadable file, and an I/O error are recorded in the diagnostics sink.
    /// A JSON `null` is treated like a missing file, as upstream does.
    pub fn load(&self) -> AppSettings {
        let _guard = self.lock();

        // `Path::is_file` mirrors `File.Exists`: a missing path and a directory
        // both return false and are treated as first run without a diagnostic.
        if !self.path.is_file() {
            return AppSettings::default();
        }

        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return AppSettings::default();
            }
            Err(error) => {
                self.diagnostics.add(&format!(
                    "Could not read the settings file; using defaults: {error}"
                ));
                return AppSettings::default();
            }
        };

        // System.Text.Json accepts a UTF-8 BOM on a stream; serde_json does not.
        let bytes = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);

        match serde_json::from_slice::<Option<AppSettings>>(bytes) {
            Ok(settings) => settings.unwrap_or_default(),
            Err(error) => {
                self.diagnostics
                    .add(&format!("Invalid settings file; using defaults: {error}"));
                AppSettings::default()
            }
        }
    }

    /// Writes the settings atomically.
    ///
    /// The file is written to `<path>.tmp`, flushed, synced to disk, and then
    /// renamed over the destination. If any step fails, the temporary file is
    /// removed and the previous destination is left untouched.
    pub fn save(&self, settings: &AppSettings) -> Result<(), SettingsError> {
        let _guard = self.lock();

        let directory = self
            .path
            .parent()
            .filter(|directory| !directory.as_os_str().is_empty())
            .ok_or(SettingsError::MissingDirectory)?;
        fs::create_dir_all(directory)?;

        let temporary_path = temporary_path(&self.path);
        let result = self.write_temporary(settings, &temporary_path);

        if result.is_err() {
            // Best effort: the original error is the one worth reporting.
            let _ = fs::remove_file(&temporary_path);
        }

        result
    }

    fn write_temporary(
        &self,
        settings: &AppSettings,
        temporary_path: &Path,
    ) -> Result<(), SettingsError> {
        let bytes = serde_json::to_vec_pretty(settings)?;
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .open(temporary_path)?;

        file.write_all(&bytes)?;
        file.flush()?;
        file.sync_all()?;
        drop(file);

        fs::rename(temporary_path, &self.path)?;
        Ok(())
    }

    /// The store is shared across threads, so a poisoned gate is recovered
    /// instead of panicking. The only state protected by the gate is the file
    /// access itself; a panic while holding it does not leave partial data in
    /// memory.
    fn lock(&self) -> MutexGuard<'_, ()> {
        self.gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn temporary_path(path: &Path) -> PathBuf {
    let mut temporary = path.as_os_str().to_os_string();
    temporary.push(".tmp");
    PathBuf::from(temporary)
}

#[cfg(test)]
mod tests {
    use super::{
        AppSettings, DiagnosticsSink, SavedDevice, SettingsError, SettingsStore, temporary_path,
    };
    use crate::device::DeviceRecord;
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Barrier, Mutex};
    use std::thread;

    #[derive(Default)]
    struct RecordingDiagnostics {
        entries: Mutex<Vec<String>>,
    }

    impl DiagnosticsSink for RecordingDiagnostics {
        fn add(&self, message: &str) {
            self.entries
                .lock()
                .expect("diagnostics lock")
                .push(message.to_owned());
        }
    }

    impl RecordingDiagnostics {
        fn entries(&self) -> Vec<String> {
            self.entries.lock().expect("diagnostics lock").clone()
        }

        fn contains(&self, needle: &str) -> bool {
            self.entries().iter().any(|entry| entry.contains(needle))
        }
    }

    struct TestDirectory {
        path: PathBuf,
    }

    impl TestDirectory {
        fn new() -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);

            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "a2dp-receiver-settings-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create test directory");

            Self { path }
        }

        fn settings_path(&self) -> PathBuf {
            self.path.join("settings.json")
        }
    }

    impl Drop for TestDirectory {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn store(path: &Path) -> (SettingsStore, Arc<RecordingDiagnostics>) {
        let diagnostics = Arc::new(RecordingDiagnostics::default());
        let store = SettingsStore::new(path, diagnostics.clone());
        (store, diagnostics)
    }

    fn saved(id: &str, name: &str) -> SavedDevice {
        SavedDevice::new(id, name)
    }

    fn settings_with(id: &str, name: &str) -> AppSettings {
        AppSettings {
            saved_devices: vec![saved(id, name)],
            last_device_id: Some(id.to_owned()),
        }
    }

    #[test]
    fn first_run_returns_defaults() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        let (store, diagnostics) = store(&path);

        let settings = store.load();

        assert!(!path.exists());
        assert_eq!(settings, AppSettings::default());
        assert!(settings.saved_devices.is_empty());
        assert_eq!(settings.last_device_id, None);
        assert!(diagnostics.entries().is_empty());
    }

    #[test]
    fn loads_legacy_json_and_migrates_the_single_target() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        fs::write(
            &path,
            r#"{
  "TargetDeviceId": "device-id",
  "TargetDeviceName": "Old phone name",
  "StartWithWindows": true
}"#,
        )
        .expect("write settings");
        let (store, diagnostics) = store(&path);

        let settings = store.load();

        assert_eq!(
            settings.saved_devices,
            vec![saved("device-id", "Old phone name")]
        );
        assert_eq!(settings.last_device_id.as_deref(), Some("device-id"));
        assert!(diagnostics.entries().is_empty());
    }

    #[test]
    fn a_legacy_target_without_a_name_uses_the_id() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        fs::write(&path, r#"{ "TargetDeviceId": "device-id" }"#).expect("write settings");
        let (store, _diagnostics) = store(&path);

        let settings = store.load();

        assert_eq!(
            settings.saved_devices,
            vec![saved("device-id", "device-id")]
        );
        assert_eq!(settings.last_device_id.as_deref(), Some("device-id"));
    }

    #[test]
    fn a_blank_legacy_target_is_ignored() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        fs::write(
            &path,
            r#"{ "TargetDeviceId": "   ", "TargetDeviceName": "Phone" }"#,
        )
        .expect("write settings");
        let (store, _diagnostics) = store(&path);

        let settings = store.load();

        assert!(settings.saved_devices.is_empty());
        assert_eq!(settings.last_device_id, None);
    }

    #[test]
    fn the_new_schema_round_trips() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        let (store, _diagnostics) = store(&path);
        let expected = AppSettings {
            saved_devices: vec![saved("id-1", "Pixel"), saved("id-2", "iPhone")],
            last_device_id: Some("id-2".to_owned()),
        };

        store.save(&expected).expect("save settings");
        let settings = store.load();

        assert_eq!(settings, expected);
    }

    #[test]
    fn duplicate_saved_devices_keep_the_last_name_and_position() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        fs::write(
            &path,
            r#"{
  "SavedDevices": [
    { "Id": "id-1", "Name": "Old" },
    { "Id": "id-2", "Name": "Other" },
    { "Id": "id-1", "Name": "New" }
  ],
  "LastDeviceId": "id-2"
}"#,
        )
        .expect("write settings");
        let (store, _diagnostics) = store(&path);

        let settings = store.load();

        assert_eq!(
            settings.saved_devices,
            vec![saved("id-1", "New"), saved("id-2", "Other")]
        );
        assert_eq!(settings.last_device_id.as_deref(), Some("id-2"));
    }

    #[test]
    fn a_saved_device_without_an_id_is_skipped() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        fs::write(
            &path,
            r#"{ "SavedDevices": [ { "Name": "No id" }, { "Id": "id-1" } ] }"#,
        )
        .expect("write settings");
        let (store, _diagnostics) = store(&path);

        let settings = store.load();

        assert_eq!(settings.saved_devices, vec![saved("id-1", "id-1")]);
    }

    #[test]
    fn a_last_device_outside_the_list_is_added() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        fs::write(&path, r#"{ "SavedDevices": [], "LastDeviceId": "id-9" }"#)
            .expect("write settings");
        let (store, _diagnostics) = store(&path);

        let settings = store.load();

        assert_eq!(settings.saved_devices, vec![saved("id-9", "id-9")]);
        assert_eq!(settings.last_device_id.as_deref(), Some("id-9"));
    }

    #[test]
    fn remembering_a_device_updates_the_name_and_last_source() {
        let mut settings = AppSettings {
            saved_devices: vec![saved("id-1", "Old"), saved("id-2", "Other")],
            last_device_id: Some("id-2".to_owned()),
        };

        settings.remember_device(&DeviceRecord::new("id-1", "New"));

        assert_eq!(
            settings.saved_devices,
            vec![saved("id-1", "New"), saved("id-2", "Other")]
        );
        assert_eq!(settings.last_device_id.as_deref(), Some("id-1"));
    }

    #[test]
    fn remembering_a_blank_device_does_nothing() {
        let mut settings = AppSettings::default();

        settings.remember_device(&DeviceRecord::new("  ", "Phone"));

        assert!(settings.saved_devices.is_empty());
        assert_eq!(settings.last_device_id, None);
    }

    #[test]
    fn clearing_the_last_source_keeps_the_saved_entry() {
        let mut settings = settings_with("id-1", "Pixel");

        settings.clear_last_device("id-1");

        assert_eq!(settings.saved_devices, vec![saved("id-1", "Pixel")]);
        assert_eq!(settings.last_device_id, None);
        assert!(settings.last_device().is_none());
    }

    #[test]
    fn clearing_another_source_keeps_the_last_source() {
        let mut settings = settings_with("id-1", "Pixel");

        settings.clear_last_device("id-2");

        assert_eq!(settings.last_device_id.as_deref(), Some("id-1"));
        assert_eq!(
            settings.last_device().map(SavedDevice::record),
            Some(DeviceRecord::new("id-1", "Pixel"))
        );
    }

    #[test]
    fn invalid_json_returns_defaults_and_adds_diagnostic() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        fs::write(&path, "{invalid").expect("write settings");
        let (store, diagnostics) = store(&path);

        let settings = store.load();

        assert_eq!(settings, AppSettings::default());
        assert!(diagnostics.contains("Invalid settings file"));
    }

    #[test]
    fn empty_file_returns_defaults_and_adds_diagnostic() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        fs::write(&path, "").expect("write settings");
        let (store, diagnostics) = store(&path);

        let settings = store.load();

        assert_eq!(settings, AppSettings::default());
        assert!(diagnostics.contains("Invalid settings file"));
    }

    #[test]
    fn json_null_returns_defaults_without_a_diagnostic() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        fs::write(&path, "null").expect("write settings");
        let (store, diagnostics) = store(&path);

        let settings = store.load();

        assert_eq!(settings, AppSettings::default());
        assert!(diagnostics.entries().is_empty());
    }

    #[test]
    fn unknown_fields_are_ignored() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        fs::write(
            &path,
            r#"{
  "SavedDevices": [ { "Id": "id-1", "Name": "Pixel", "Future": true } ],
  "LastDeviceId": "id-1",
  "StartWithWindows": true,
  "FutureSettings": { "nested": 1 }
}"#,
        )
        .expect("write settings");
        let (store, diagnostics) = store(&path);

        let settings = store.load();

        assert_eq!(settings, settings_with("id-1", "Pixel"));
        assert!(diagnostics.entries().is_empty());
    }

    #[test]
    fn a_directory_at_the_settings_path_is_treated_as_missing() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        fs::create_dir(&path).expect("create directory at the settings path");
        let (store, diagnostics) = store(&path);

        let settings = store.load();

        assert_eq!(settings, AppSettings::default());
        assert!(diagnostics.entries().is_empty());
    }

    #[test]
    fn a_utf8_bom_is_accepted() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        let mut bytes = b"\xEF\xBB\xBF".to_vec();
        bytes.extend_from_slice(br#"{"TargetDeviceId":"device-id"}"#);
        fs::write(&path, bytes).expect("write settings");
        let (store, diagnostics) = store(&path);

        let settings = store.load();

        assert_eq!(settings.last_device_id.as_deref(), Some("device-id"));
        assert!(diagnostics.entries().is_empty());
    }

    #[test]
    fn a_json_array_is_rejected_as_invalid_json() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        fs::write(&path, "[]").expect("write settings");
        let (store, diagnostics) = store(&path);

        let settings = store.load();

        assert_eq!(settings, AppSettings::default());
        assert!(diagnostics.contains("Invalid settings file"));
    }

    #[test]
    fn duplicate_properties_use_the_last_value() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        fs::write(&path, r#"{"LastDeviceId":"first","LastDeviceId":"second"}"#)
            .expect("write settings");
        let (store, diagnostics) = store(&path);

        let settings = store.load();

        assert_eq!(settings.last_device_id.as_deref(), Some("second"));
        assert!(diagnostics.entries().is_empty());
    }

    #[test]
    fn a_duplicate_property_can_reset_to_null() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        fs::write(&path, r#"{"LastDeviceId":"first","LastDeviceId":null}"#)
            .expect("write settings");
        let (store, diagnostics) = store(&path);

        let settings = store.load();

        assert_eq!(settings.last_device_id, None);
        assert!(diagnostics.entries().is_empty());
    }

    #[test]
    fn unicode_device_names_round_trip() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        let (store, _diagnostics) = store(&path);
        let expected = settings_with("device-id", "Teléfono 📱");

        store.save(&expected).expect("save settings");

        assert_eq!(store.load(), expected);
    }

    #[test]
    fn save_creates_missing_directories() {
        let directory = TestDirectory::new();
        let path = directory.path.join("nested").join("settings.json");
        let (store, _diagnostics) = store(&path);
        let expected = settings_with("device-id", "Phone");

        store.save(&expected).expect("save settings");

        assert!(path.exists());
        assert_eq!(store.load(), expected);
    }

    #[test]
    fn save_replaces_an_existing_file() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        let (store, _diagnostics) = store(&path);

        store
            .save(&settings_with("first", "First"))
            .expect("save first settings");
        store
            .save(&settings_with("second", "Second"))
            .expect("save second settings");

        assert_eq!(store.load().last_device_id.as_deref(), Some("second"));
        assert!(!temporary_path(&path).exists());
    }

    #[test]
    fn serialized_json_uses_the_new_field_names() {
        let directory = TestDirectory::new();
        let path = directory.settings_path();
        let (store, _diagnostics) = store(&path);

        store
            .save(&settings_with("device-id", "Phone"))
            .expect("save settings");
        let json = fs::read_to_string(&path).expect("read settings");

        assert!(json.contains("\"SavedDevices\""));
        assert!(json.contains("\"LastDeviceId\""));
        assert!(json.contains("\"Id\""));
        assert!(json.contains("\"Name\""));
        assert!(!json.contains("\"TargetDeviceId\""));
        assert!(!json.contains("\"TargetDeviceName\""));
        assert!(!json.contains("UpdateNotificationsEnabled"));
    }

    #[test]
    fn a_failed_save_leaves_no_temporary_file() {
        let directory = TestDirectory::new();
        let blocker = directory.path.join("blocked");
        fs::write(&blocker, "not a directory").expect("write blocker");
        let path = blocker.join("settings.json");
        let (store, _diagnostics) = store(&path);

        let result = store.save(&AppSettings::default());

        assert!(matches!(result, Err(SettingsError::Io(_))));
        assert!(!temporary_path(&path).exists());
    }

    #[test]
    fn concurrent_saves_always_produce_complete_json() {
        const THREADS: usize = 20;

        let directory = TestDirectory::new();
        let path = directory.settings_path();
        let diagnostics = Arc::new(RecordingDiagnostics::default());
        let store = Arc::new(SettingsStore::new(path.clone(), diagnostics));
        let barrier = Arc::new(Barrier::new(THREADS));

        let handles: Vec<_> = (0..THREADS)
            .map(|index| {
                let store = Arc::clone(&store);
                let barrier = Arc::clone(&barrier);
                thread::spawn(move || {
                    barrier.wait();
                    store.save(&settings_with(&format!("device-{index}"), "Phone"))
                })
            })
            .collect();

        for handle in handles {
            handle
                .join()
                .expect("save thread should not panic")
                .expect("save should succeed");
        }

        let saved = store.load();
        assert!(
            saved
                .last_device_id
                .as_deref()
                .is_some_and(|id| id.starts_with("device-"))
        );
        assert!(!temporary_path(&path).exists());
    }
}
