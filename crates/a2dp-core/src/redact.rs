//! Redaction for the copyable diagnostics report.
//!
//! ADR-0006 requires the copyable report to hide full Bluetooth device IDs and
//! user-specific paths while keeping a stable short token so two entries can be
//! correlated. The raw log on disk keeps the original values for local
//! debugging.
//!
//! The redactor is deliberately conservative: it recognizes Windows extended
//! paths (`\\?\...`) and `X:\Users\<name>\...` / `X:\Documents and
//! Settings\<name>\...`. Unrecognized text is left unchanged, which keeps the
//! report useful when a new log message appears.

/// Replaces device paths and user-profile path segments in `input`.
pub fn redact(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut output = String::with_capacity(input.len());
    let mut index = 0;

    while index < bytes.len() {
        if input[index..].starts_with("\\\\?\\") {
            let start = index;
            let mut end = index + 4;
            while end < bytes.len() && !is_token_terminator(bytes[end]) {
                end += 1;
            }
            output.push_str(&device_token(&input[start..end]));
            index = end;
            continue;
        }

        if let Some((user_start, user_end)) = user_path_range(input, index) {
            output.push_str(&input[index..user_start]);
            output.push_str("<user>");
            index = user_end;
            continue;
        }

        if let Some(character) = input[index..].chars().next() {
            output.push(character);
            index += character.len_utf8();
        } else {
            break;
        }
    }

    output
}

fn device_token(value: &str) -> String {
    // FNV-1a is stable across runs and cheap; it is not a security primitive,
    // but the report only needs correlation, not secrecy of the hash.
    let mut hash = 0x811c_9dc5u32;
    for byte in value.as_bytes() {
        hash ^= u32::from(*byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    format!("<device:{hash:08x}>")
}

fn is_token_terminator(byte: u8) -> bool {
    byte.is_ascii_whitespace() || matches!(byte, b']' | b')' | b',' | b';' | b'"' | b'\'')
}

/// Returns the range of the user-name segment in a profile path at `start`.
fn user_path_range(input: &str, start: usize) -> Option<(usize, usize)> {
    let bytes = input.as_bytes();
    if start + 3 > bytes.len()
        || !bytes[start].is_ascii_alphabetic()
        || bytes[start + 1] != b':'
        || (bytes[start + 2] != b'\\' && bytes[start + 2] != b'/')
    {
        return None;
    }

    let separator = bytes[start + 2];
    let segment_start = start + 3;
    let segment_end = find_separator(bytes, segment_start, separator)?;
    let segment = &input[segment_start..segment_end];

    if !(segment.eq_ignore_ascii_case("Users")
        || segment.eq_ignore_ascii_case("Documents and Settings"))
    {
        return None;
    }

    let user_start = segment_end + 1;
    if user_start >= bytes.len() {
        return None;
    }

    let user_end = bytes[user_start..]
        .iter()
        .position(|byte| *byte == b'\\' || *byte == b'/')
        .map_or(bytes.len(), |offset| user_start + offset);

    if user_end == user_start {
        return None;
    }

    Some((user_start, user_end))
}

fn find_separator(bytes: &[u8], from: usize, separator: u8) -> Option<usize> {
    bytes[from..]
        .iter()
        .position(|byte| {
            *byte == separator
                || (separator == b'\\' && *byte == b'/')
                || (separator == b'/' && *byte == b'\\')
        })
        .map(|offset| from + offset)
}

#[cfg(test)]
mod tests {
    use super::redact;

    #[test]
    fn a_bluetooth_device_path_is_replaced_with_a_stable_token() {
        let input = "A2DP source found: Pixel [\\\\?\\BTHENUM#{0000}\\SNK]";
        let output = redact(input);

        assert!(output.contains("A2DP source found: Pixel [<device:"));
        assert!(!output.contains("BTHENUM"));
        assert!(output.ends_with(">]"));
    }

    #[test]
    fn the_same_device_path_produces_the_same_token() {
        let first = redact("[\\\\?\\BTHENUM#{0000}\\SNK]");
        let second = redact("again [\\\\?\\BTHENUM#{0000}\\SNK]");

        let first_token = token(&first);
        let second_token = token(&second);
        assert_eq!(first_token, second_token);
    }

    #[test]
    fn different_device_paths_produce_different_tokens() {
        let first = redact("[\\\\?\\BTHENUM#{1111}\\SNK]");
        let second = redact("[\\\\?\\BTHENUM#{2222}\\SNK]");

        assert_ne!(token(&first), token(&second));
    }

    #[test]
    fn an_extended_path_is_redacted_as_a_device_token() {
        let output = redact("open \\\\?\\C:\\Users\\Carlos\\file.txt");

        assert!(!output.contains("Carlos"));
        assert!(output.contains("<device:"));
    }

    #[test]
    fn a_user_profile_path_hides_the_user_name() {
        let input = r"settings C:\Users\Carlos\AppData\Local\A2DPReceiver\settings.json";
        let output = redact(input);

        assert!(output.contains(r"C:\Users\<user>\AppData\Local"));
        assert!(!output.contains("Carlos"));
    }

    #[test]
    fn the_user_path_match_is_case_insensitive_and_preserves_the_prefix() {
        let output = redact(r"c:\users\Carlos\file");

        assert!(output.starts_with(r"c:\users\<user>\file"));
        assert!(!output.contains("Carlos"));
    }

    #[test]
    fn forward_slashes_are_supported() {
        let output = redact("D:/Users/Maria/file");

        assert_eq!(output, "D:/Users/<user>/file");
    }

    #[test]
    fn documents_and_settings_is_supported() {
        let output = redact(r"C:\Documents and Settings\Carlos\file");

        assert_eq!(output, r"C:\Documents and Settings\<user>\file");
    }

    #[test]
    fn a_profile_shaped_path_is_redacted_and_unrelated_paths_are_unchanged() {
        let input = r"C:\Users\Public\file";
        // "Public" has the profile shape and is hidden with the rest.
        assert_eq!(redact(input), r"C:\Users\<user>\file");

        let unrelated = r"C:\Windows\System32\file";
        assert_eq!(redact(unrelated), unrelated);
    }

    #[test]
    fn multiple_occurrences_are_all_redacted() {
        let output = redact(r"C:\Users\Carlos\a and C:\Users\Maria\b and \\?\BTHENUM#x\SNK");

        assert!(!output.contains("Carlos"));
        assert!(!output.contains("Maria"));
        assert!(!output.contains("BTHENUM"));
    }

    #[test]
    fn unknown_text_is_unchanged() {
        let input = "state: Connected (retry 0)\r\nno paths here\r\n";
        assert_eq!(redact(input), input);
    }

    #[test]
    fn unicode_text_around_a_token_is_preserved() {
        let output = redact("Ação: \\\\?\\BTHENUM#x\\SNK — fim");

        assert!(output.contains("Ação: <device:"));
        assert!(output.contains(" — fim"));
    }

    #[test]
    fn an_empty_input_stays_empty() {
        assert_eq!(redact(""), "");
    }

    fn token(value: &str) -> &str {
        let start = value.find("<device:").expect("device token");
        let end = value[start..].find('>').expect("token end");
        &value[start..start + end + 1]
    }
}
