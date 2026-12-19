use unicode_segmentation::UnicodeSegmentation;

/// Split a display label into a shrinkable stem and a suffix to keep together.
/// The borrowed parts concatenate to the original label, including separators.
/// A final single grapheme or number (optionally prefixed by '#') takes priority
/// over a compound extension in the last path component.
pub fn split_label_suffix(label: &str) -> (&str, &str) {
    let name = label.rsplit(['/', '\\']).next().unwrap_or_default();
    if let Some((stem, token)) = name.rsplit_once(char::is_whitespace) {
        let number = token.strip_prefix('#').unwrap_or(token);
        if !stem.trim().is_empty()
            && ((!number.is_empty() && number.chars().all(char::is_numeric))
                || (token.graphemes(true).count() == 1 && token.chars().any(char::is_alphanumeric)))
        {
            return label.split_at(label.len() - name.len() + stem.trim_end().len());
        }
    }
    let mut start = name.len();
    while let Some((stem, extension)) = name[..start].rsplit_once('.') {
        if stem.is_empty() || extension.is_empty() || !extension.chars().all(char::is_alphanumeric)
        {
            break;
        }
        start = stem.len();
    }
    label.split_at(label.len() - name.len() + start)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_extensions_and_disambiguators_losslessly() {
        for (stem, suffix) in [
            ("vault-lighting", ".scene.ron"),
            ("x", ".png"),
            (".config", ".json"),
            ("foo.bar/场景", ".场景.ron"),
            ("foo.bar\\صورة", ".png"),
            ("Power cell", " A"),
            ("Power cell", " B"),
            ("Power cell", " #12"),
            ("Model", "  123"),
            ("صندوق", " ب"),
            ("电池", "　甲"),
            ("Cell", " e\u{301}"),
            ("", ""),
            ("a", ""),
            (".gitignore", ""),
            ("thing.", ""),
            ("Cell ", ""),
            ("two words", ""),
            ("foo.bar/file", ""),
            ("Item #", ""),
        ] {
            let label = format!("{stem}{suffix}");
            assert_eq!(split_label_suffix(&label), (stem, suffix), "{label}");
        }
    }
}
