//! The current Windows user locale.
//!
//! The application uses the user locale tag (`en-US`, `pt-BR`, `pt-PT`, ...) to
//! select the UI catalog. `UiStrings::for_tag` maps every `pt*` tag to the
//! neutral Portuguese catalog and every unsupported tag to English.

use windows::Win32::Globalization::GetUserDefaultLocaleName;

/// The fallback tag when Windows cannot report a locale.
pub const DEFAULT_LOCALE: &str = "en-US";

/// Returns the Windows user locale name, or [`DEFAULT_LOCALE`] on failure.
pub fn user_locale_name() -> String {
    // LOCALE_NAME_MAX_LENGTH is 85 on current Windows.
    let mut buffer = [0u16; 85];
    // SAFETY: the buffer is valid and the API writes at most its length.
    let length = unsafe { GetUserDefaultLocaleName(&mut buffer) };
    if length <= 1 {
        return DEFAULT_LOCALE.to_owned();
    }

    let length = (length as usize - 1).min(buffer.len());
    let name = String::from_utf16_lossy(&buffer[..length]);
    if name.trim().is_empty() {
        DEFAULT_LOCALE.to_owned()
    } else {
        name
    }
}

#[cfg(test)]
mod tests {
    use super::{DEFAULT_LOCALE, user_locale_name};

    #[test]
    fn the_user_locale_is_not_empty() {
        let name = user_locale_name();

        assert!(!name.trim().is_empty());
        assert!(!name.contains('\0'));
    }

    #[test]
    fn the_default_is_english() {
        assert_eq!(DEFAULT_LOCALE, "en-US");
    }
}

#[cfg(all(test, feature = "windows-integration"))]
mod integration_tests {
    use super::user_locale_name;

    #[test]
    #[ignore = "requires an interactive Windows session"]
    fn the_real_user_locale_is_reported() {
        let name = user_locale_name();
        eprintln!("user locale: {name}");
        assert!(!name.is_empty());
    }
}
