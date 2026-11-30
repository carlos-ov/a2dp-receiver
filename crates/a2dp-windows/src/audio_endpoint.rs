//! The default Windows audio render endpoint.
//!
//! Port of `BluetoothAudioReceiver.App.AudioEndpointService`. The window shows
//! which speakers Windows will play into; the query can fail on Remote Desktop
//! or a machine without a sound card, so the caller supplies the localized
//! "No default output" fallback.
//!
//! Diagnostics are the caller's job: the result carries the resolved name and an
//! optional error, so the app can log the same two upstream messages without
//! this module depending on the selected locale.

use windows::Devices::Enumeration::DeviceInformation;
use windows::Media::Devices::{AudioDeviceRole, MediaDevice};
use windows::core::HSTRING;

use super::com::{ComApartment, Hresult};

/// The default render endpoint, or the fallback name and the query error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderEndpoint {
    name: String,
    error: Option<Hresult>,
}

impl RenderEndpoint {
    /// The endpoint name, or the fallback when no usable name is available.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The query error, when the default endpoint could not be resolved.
    pub fn error(&self) -> Option<&Hresult> {
        self.error.as_ref()
    }

    /// A fallback endpoint with no query error.
    ///
    /// Test hosts use this so a unit test never touches the real audio stack.
    pub fn fallback(name: &str) -> Self {
        Self {
            name: name.to_owned(),
            error: None,
        }
    }
}

/// Queries the default render endpoint.
///
/// `fallback` is returned when Windows reports no default endpoint, a blank ID,
/// or a blank name. A query failure returns the fallback plus the error.
pub fn default_render_endpoint(fallback: &str) -> RenderEndpoint {
    match query_default_render_name(fallback) {
        Ok(name) => RenderEndpoint { name, error: None },
        Err(error) => RenderEndpoint {
            name: fallback.to_owned(),
            error: Some(error),
        },
    }
}

/// Queries the default render endpoint on a dedicated MTA thread.
///
/// Use this from threads that must not initialize COM themselves, such as the
/// UI thread. The short-lived thread owns its apartment and joins before this
/// returns.
pub fn default_render_endpoint_threaded(fallback: &str) -> RenderEndpoint {
    let owned_fallback = fallback.to_owned();
    let thread_fallback = owned_fallback.clone();

    let thread = std::thread::Builder::new()
        .name("a2dp-endpoint".to_owned())
        .spawn(move || match ComApartment::initialize_mta() {
            Ok(_apartment) => default_render_endpoint(&thread_fallback),
            Err(error) => RenderEndpoint {
                name: thread_fallback,
                error: Some(Hresult::new(
                    0,
                    format!("COM initialization failed: {error}"),
                )),
            },
        });

    match thread {
        Ok(handle) => match handle.join() {
            Ok(endpoint) => endpoint,
            Err(_) => RenderEndpoint {
                name: owned_fallback,
                error: Some(Hresult::new(0, "the endpoint thread panicked")),
            },
        },
        Err(error) => RenderEndpoint {
            name: owned_fallback,
            error: Some(Hresult::new(
                0,
                format!("could not start the endpoint thread: {error}"),
            )),
        },
    }
}

/// A wrapper for callers that prefer a `Result` and supply the fallback first.
pub fn try_default_render_name(fallback: &str) -> Result<String, Hresult> {
    query_default_render_name(fallback)
}

fn query_default_render_name(fallback: &str) -> Result<String, Hresult> {
    let id = MediaDevice::GetDefaultAudioRenderId(AudioDeviceRole::Default)?;
    let id = id.to_string();
    if !has_id(&id) {
        return Ok(fallback.to_owned());
    }

    let device = DeviceInformation::CreateFromIdAsync(&HSTRING::from(id.as_str()))?.join()?;
    let name = device.Name()?.to_string();
    Ok(usable_name(&name, fallback))
}

/// Whether Windows returned a usable endpoint ID.
fn has_id(id: &str) -> bool {
    !id.trim().is_empty()
}

/// The upstream `string.IsNullOrWhiteSpace(device?.Name) ? fallback : device.Name`.
fn usable_name(name: &str, fallback: &str) -> String {
    if name.trim().is_empty() {
        fallback.to_owned()
    } else {
        name.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::{has_id, usable_name};

    #[test]
    fn a_blank_id_is_not_usable() {
        assert!(!has_id(""));
        assert!(!has_id(" \t\r\n"));
    }

    #[test]
    fn a_real_id_is_usable() {
        assert!(has_id(
            "{0.0.0.00000000}.{01234567-89ab-cdef-0123-456789abcdef}"
        ));
    }

    #[test]
    fn a_real_name_is_preserved() {
        assert_eq!(
            usable_name("Speakers (Realtek)", "No default output"),
            "Speakers (Realtek)"
        );
    }

    #[test]
    fn a_blank_name_uses_the_localized_fallback() {
        assert_eq!(usable_name("", "No default output"), "No default output");
        assert_eq!(
            usable_name("  \t", "No default output"),
            "No default output"
        );
    }
}

#[cfg(all(test, feature = "windows-integration"))]
mod integration_tests {
    use super::default_render_endpoint;
    use crate::ComApartment;

    #[test]
    #[ignore = "requires an interactive Windows session"]
    fn the_default_render_endpoint_resolves() {
        let _apartment = ComApartment::initialize_mta().expect("MTA");
        let endpoint = default_render_endpoint("No default output");

        assert!(
            endpoint.error().is_none(),
            "query failed: {:?}",
            endpoint.error()
        );
        assert!(!endpoint.name().trim().is_empty());
        eprintln!("default render endpoint: '{}'", endpoint.name());
    }
}
