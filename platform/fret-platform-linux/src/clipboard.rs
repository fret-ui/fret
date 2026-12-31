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
}
