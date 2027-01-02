//! Persistent Wayland and X11 clipboard ownership.

/// Failure to probe, read or publish a native clipboard representation.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadError {
    /// The requested representation is absent or incomplete.
    ContentUnavailable,
    /// This session lacks the required clipboard protocol.
    Unsupported,
    /// The representation exceeds the caller's budget or the protocol limit.
    PayloadTooLarge,
    /// The underlying clipboard service failed.
    Native(String),
}

#[cfg(target_os = "linux")]
fn native_error(error: impl std::fmt::Display) -> ReadError {
    ReadError::Native(error.to_string())
}
#[cfg(target_os = "linux")]
mod native;
#[cfg(target_os = "linux")]
pub use native::*;

mod x11_selection;

const MIME_NAME_MAX: usize = 255;

pub(crate) fn validate_mime_name(mime: &str) -> Result<(), ReadError> {
    if mime.is_empty() || mime.bytes().any(|b| b == 0) {
        return Err(ReadError::Unsupported);
    }
    if mime.len() > MIME_NAME_MAX {
        return Err(ReadError::PayloadTooLarge);
    }
    Ok(())
}

fn snapshot_formats<T>(
    candidates: &[std::borrow::Cow<'_, str>],
    snapshot: impl FnOnce() -> Result<T, ReadError>,
    mut contains: impl FnMut(&T, &str) -> Result<bool, ReadError>,
) -> Result<Vec<String>, ReadError> {
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let names = snapshot()?;
    let mut seen = std::collections::HashSet::new();
    let mut available = Vec::new();
    for mime in candidates {
        if !seen.insert(mime) {
            continue;
        }
        let aliases: &[&str] = match mime.as_ref() {
            "text/plain" => &[
                "text/plain",
                "text/plain;charset=utf-8",
                "text/plain;charset=UTF-8",
                "UTF8_STRING",
                "STRING",
                "TEXT",
            ],
            "image/*" => &["image/png"],
            other => &[other],
        };
        for alias in aliases {
            if contains(&names, alias)? {
                available.push(mime.to_string());
                break;
            }
        }
    }
    Ok(available)
}

fn wayland_plain_aliases(formats: &[(&str, &[u8])]) -> bool {
    formats
        .first()
        .is_some_and(|(mime, _)| *mime == "text/plain")
}

const X11_PLAIN_TEXT_ALIASES: [&str; 3] = [
    "UTF8_STRING",
    "text/plain;charset=utf-8",
    "text/plain;charset=UTF-8",
];

pub(crate) fn expand_x11_targets<'a>(
    formats: &[(&'a str, &'a [u8])],
) -> Vec<(&'a str, std::sync::Arc<[u8]>)> {
    let mut seen = std::collections::HashSet::new();
    let mut expanded = Vec::with_capacity(formats.len());
    let mut plain_payload: Option<std::sync::Arc<[u8]>> = None;
    for &(mime, bytes) in formats {
        if !seen.insert(mime) {
            continue;
        }
        let shared: std::sync::Arc<[u8]> = std::sync::Arc::from(bytes);
        if mime == "text/plain" {
            plain_payload = Some(std::sync::Arc::clone(&shared));
        }
        expanded.push((mime, shared));
    }
    if let Some(payload) = plain_payload {
        for alias in X11_PLAIN_TEXT_ALIASES {
            if seen.insert(alias) {
                expanded.push((alias, std::sync::Arc::clone(&payload)));
            }
        }
    }
    expanded
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_aliases_only_an_explicit_plain_fallback() {
        let mixed = [
            ("text/plain", b"red".as_slice()),
            ("application/json", b"{}"),
            ("text/html", b"<b>red</b>"),
        ];
        assert!(!wayland_plain_aliases(&mixed[1..]));
        assert!(wayland_plain_aliases(&mixed));
    }

    #[test]
    fn one_targets_snapshot_even_on_failure_or_duplicate_candidates() {
        let mut reads = 0;
        let candidates = ["text/html", "text/html", "image/*", "text/plain", "image/*"]
            .map(std::borrow::Cow::Borrowed);
        let mut probes = 0;
        let names = snapshot_formats(
            &candidates,
            || {
                reads += 1;
                Ok(["image/png", "UTF8_STRING"])
            },
            |names, name| {
                if name == "text/html" {
                    probes += 1;
                }
                Ok(names.contains(&name))
            },
        )
        .unwrap();
        assert_eq!(names, ["image/*", "text/plain"]);
        assert_eq!((reads, probes), (1, 1));
        assert!(
            snapshot_formats::<()>(
                &candidates,
                || {
                    reads += 1;
                    Err(ReadError::ContentUnavailable)
                },
                |_, _| panic!()
            )
            .is_err()
        );
        assert_eq!(reads, 2);
    }

    #[test]
    fn mime_name_validation_rejects_empty_nul_and_oversized_names() {
        assert_eq!(validate_mime_name("text/plain"), Ok(()));
        assert_eq!(
            validate_mime_name(&format!("application/{}", "a".repeat(243))),
            Ok(())
        );
        assert_eq!(validate_mime_name(""), Err(ReadError::Unsupported));
        assert_eq!(
            validate_mime_name("text/plain\0bad"),
            Err(ReadError::Unsupported)
        );
        assert_eq!(
            validate_mime_name(&"a".repeat(256)),
            Err(ReadError::PayloadTooLarge)
        );
        assert_eq!(
            validate_mime_name(&"a".repeat(70_000)),
            Err(ReadError::PayloadTooLarge)
        );
    }

    #[test]
    fn x11_plain_text_offer_expands_utf8_aliases_without_duplicates() {
        let expanded =
            expand_x11_targets(&[("text/plain", b"hello"), ("text/html", b"<b>hello</b>")]);
        let names: Vec<_> = expanded.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                "text/plain",
                "text/html",
                "UTF8_STRING",
                "text/plain;charset=utf-8",
                "text/plain;charset=UTF-8",
            ]
        );
        let plain = &expanded[0].1;
        for (_, payload) in &expanded[2..] {
            assert!(std::sync::Arc::ptr_eq(plain, payload));
        }

        // Caller-provided aliases are preserved and never duplicated.
        let with_existing = expand_x11_targets(&[
            ("text/plain", b"a"),
            ("UTF8_STRING", b"custom"),
            ("text/plain", b"ignored"),
        ]);
        let names: Vec<_> = with_existing.iter().map(|(name, _)| *name).collect();
        assert_eq!(
            names,
            [
                "text/plain",
                "UTF8_STRING",
                "text/plain;charset=utf-8",
                "text/plain;charset=UTF-8",
            ]
        );
        assert_eq!(with_existing[1].1.as_ref(), b"custom");
        assert!(std::sync::Arc::ptr_eq(
            &with_existing[0].1,
            &with_existing[2].1
        ));
        assert!(std::sync::Arc::ptr_eq(
            &with_existing[0].1,
            &with_existing[3].1
        ));

        // Non-plain offers do not synthesize UTF-8 text aliases.
        let non_plain = expand_x11_targets(&[("text/html", b"<p>x</p>"), ("image/png", b"png")]);
        let names: Vec<_> = non_plain.iter().map(|(name, _)| *name).collect();
        assert_eq!(names, ["text/html", "image/png"]);
    }
}
