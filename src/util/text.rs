pub(crate) const MIN_TYPO_CHARS: usize = 4;

pub(crate) fn collapse_whitespace(value: &str) -> Option<String> {
    let mut cleaned = String::with_capacity(value.len());
    for word in value.split_whitespace() {
        if !cleaned.is_empty() {
            cleaned.push(' ');
        }
        cleaned.push_str(word);
    }
    (!cleaned.is_empty()).then_some(cleaned)
}

pub(crate) fn percent_encoded(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

pub(crate) fn normalize_for_compare(value: &str) -> String {
    collapse_whitespace(value)
        .map(|value| value.to_ascii_lowercase())
        .unwrap_or_default()
}

pub(crate) fn zip_plus_four(postcode: &str) -> Option<(&str, &str)> {
    let (zip, plus_four) = postcode.split_once('-')?;
    let digits = |part: &str, length: usize| {
        part.len() == length && part.bytes().all(|byte| byte.is_ascii_digit())
    };
    (digits(zip, 5) && digits(plus_four, 4)).then_some((zip, plus_four))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collapses_internal_and_edge_whitespace() {
        assert_eq!(
            collapse_whitespace("  King   Street "),
            Some("King Street".to_string())
        );
        assert_eq!(collapse_whitespace("   "), None);
        assert_eq!(collapse_whitespace(""), None);
    }
}
