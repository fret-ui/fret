//! Logical lengths for registered MIME formats in padded global memory.
use std::num::NonZeroUsize;

use super::ReadError;

const MIME_LABEL_MAX: usize = 127;
// One custom label and optional PNG plus their lengths fit in 512 padded bytes.
const LENGTH_RECORD_MAX: usize = (size_of::<u64>() + 2 * MIME_LABEL_MAX + 1).next_power_of_two();
pub(super) const PAYLOAD_PADDING_MAX: usize = 4096;

pub(super) fn registration_name(name: &str) -> std::borrow::Cow<'_, str> {
    if name.len() == 52 {
        std::borrow::Cow::Owned(format!("{name}\0"))
    } else {
        std::borrow::Cow::Borrowed(name)
    }
}

pub(super) fn length_record(mime: &str, len: usize) -> Result<Vec<u8>, ReadError> {
    if mime.is_empty() || mime.bytes().any(|b| b == 0) {
        return Err(ReadError::Unsupported);
    }
    let name_len = u8::try_from(mime.len()).map_err(|_| ReadError::PayloadTooLarge)?;
    // Each representation carries a byte-counted MIME label and logical size.
    let mut record = Vec::with_capacity(1 + size_of::<u64>() + mime.len());
    record.push(name_len);
    record.extend_from_slice(&(len as u64).to_le_bytes());
    record.extend_from_slice(mime.as_bytes());
    Ok(record)
}

pub(super) fn build_length_records(
    formats: &[(&str, &[u8])],
    standard: bool,
) -> Result<Vec<u8>, ReadError> {
    if formats.is_empty() {
        return Err(ReadError::ContentUnavailable);
    }
    let mut lengths = Vec::new();
    let mut seen = Vec::with_capacity(formats.len());
    for &(mime, bytes) in formats {
        if mime.is_empty() || mime.bytes().any(|b| b == 0) {
            return Err(ReadError::Unsupported);
        }
        if seen
            .iter()
            .any(|prev: &&str| prev.eq_ignore_ascii_case(mime))
        {
            return Err(ReadError::Unsupported);
        }
        seen.push(mime);
        match mime {
            "text/plain" | "text/html" if standard => {
                std::str::from_utf8(bytes).map_err(|error| ReadError::Native(error.to_string()))?;
            }
            _ => {
                lengths.extend(length_record(mime, bytes.len())?);
                if lengths.len() > LENGTH_RECORD_MAX {
                    return Err(ReadError::PayloadTooLarge);
                }
            }
        }
    }
    Ok(lengths)
}

pub(super) fn read_padding_record(
    mime: &str,
    size: Option<NonZeroUsize>,
    read: impl FnOnce(&mut [u8]) -> Result<usize, ReadError>,
) -> Result<Option<usize>, ReadError> {
    let Some(size) = size.filter(|size| size.get() <= LENGTH_RECORD_MAX) else {
        return Ok(None);
    };
    let mut record = [0; LENGTH_RECORD_MAX];
    let record = &mut record[..size.get()];
    if read(record)? != record.len() {
        return Ok(None);
    }
    Ok(logical_size(mime, record))
}

fn logical_size(mime: &str, record: &[u8]) -> Option<usize> {
    let mut rest = record;
    let mut found = None;
    while let Some((&size, bytes)) = rest.split_first() {
        if size == 0 {
            return bytes.iter().all(|&b| b == 0).then_some(found).flatten();
        }
        let (len, labels) = bytes.split_first_chunk::<8>()?;
        let (name, tail) = labels.split_at_checked(size as usize)?;
        if name.eq_ignore_ascii_case(mime.as_bytes()) {
            if found.is_some() {
                return None;
            }
            found = Some(usize::try_from(u64::from_le_bytes(*len)).ok()?);
        }
        rest = tail;
    }
    found
}

pub(super) fn read_payload(
    native_size: usize,
    logical_size: Option<usize>,
    limit: usize,
    read: impl FnOnce(&mut [u8]) -> Result<usize, ReadError>,
) -> Result<Vec<u8>, ReadError> {
    let logical_size = logical_size.filter(|&len| {
        native_size
            .checked_sub(len)
            .is_some_and(|padding| padding <= PAYLOAD_PADDING_MAX)
    });
    if native_size > limit && logical_size.is_none_or(|len| len > limit) {
        return Err(ReadError::PayloadTooLarge);
    }
    let mut bytes = vec![0; native_size];
    if read(&mut bytes)? != native_size {
        return Err(ReadError::ContentUnavailable);
    }
    if let Some(len) = logical_size
        && bytes[len..].iter().all(|&byte| byte == 0)
    {
        bytes.truncate(len);
    }
    if bytes.len() > limit {
        return Err(ReadError::PayloadTooLarge);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn windows_secondary_png_uses_its_own_exact_length() {
        let mut record = length_record("application/x-color", 2).unwrap();
        record.extend(length_record("image/png", 3).unwrap());
        record.extend([0; 8]);
        assert_eq!(
            windows_read("application/x-color", &record, &[3, 0, 0, 0], 2).unwrap(),
            [3, 0]
        );
        assert_eq!(
            windows_read("image/png", &record, &[1, 2, 0, 0], 3).unwrap(),
            [1, 2, 0]
        );
        assert!(windows_read("image/png", &record, &[1, 2, 0, 1], 3).is_err());
    }

    #[test]
    fn windows_length_preserves_binary_zeroes_and_ignores_unrelated_records() {
        let name = "application/vnd.fret";
        let mut record = length_record(name, 2).unwrap();
        record.extend([0; 3]);
        let padded = [42, 0, 0, 0];
        let read = |mime, record: &[u8]| windows_read(mime, record, &padded, usize::MAX).unwrap();
        assert_eq!(read("application/vnd.fret.other", &record), padded);
        assert_eq!(read(name, &length_record(name, 10).unwrap()), padded);
        assert_eq!(read(name, &length_record(name, 0).unwrap()), padded);
        assert_eq!(read(name, &record), [42, 0]);
        assert!(
            windows_read(name, &length_record(name, 0).unwrap(), &[0], usize::MAX)
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn windows_registration_preserves_the_native_name_at_the_small_buffer_boundary() {
        let name = format!("application/{}", "x".repeat(40));
        let registered = registration_name(&name);
        assert_eq!(registered.strip_suffix('\0'), Some(name.as_str()));
        assert!(matches!(
            registration_name("application/octet-stream"),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    #[test]
    fn windows_length_record_accepts_padding_after_the_maximum_mime_name() {
        let name = format!(
            "{}/{}",
            "a".repeat(MIME_LABEL_MAX),
            "b".repeat(MIME_LABEL_MAX)
        );
        assert_eq!(name.len(), u8::MAX as usize);
        let mut record = length_record(&name, 2).unwrap();
        record.resize(record.len().next_multiple_of(16), 0);
        let payload = [0x0f, 0, 0, 0];
        assert_eq!(
            windows_read(&name, &record, &payload, usize::MAX).unwrap(),
            [0x0f, 0]
        );
    }

    #[test]
    fn windows_length_record_is_bounded_before_copying_native_bytes() {
        use std::num::NonZeroUsize;

        let mime = "application/octet-stream";
        let payload = [42, 0, 0, 0];
        for size in [NonZeroUsize::new(513), NonZeroUsize::new(1 << 20), None] {
            let logical_size = read_padding_record(mime, size, |_| {
                panic!("invalid clipboard length metadata must not be read");
            })
            .unwrap();
            let read = read_payload(payload.len(), logical_size, usize::MAX, |out| {
                out.copy_from_slice(&payload);
                Ok(out.len())
            })
            .unwrap();
            assert_eq!(read, payload);
        }
        let mut record = length_record(mime, 2).unwrap();
        record.resize(512, 0);
        assert_eq!(
            windows_read(mime, &record, &payload, usize::MAX).unwrap(),
            [42, 0]
        );
    }

    fn windows_read(
        mime: &str,
        record: &[u8],
        payload: &[u8],
        limit: usize,
    ) -> Result<Vec<u8>, ReadError> {
        let logical_size =
            read_padding_record(mime, std::num::NonZeroUsize::new(record.len()), |out| {
                out.copy_from_slice(record);
                Ok(out.len())
            })?;
        read_payload(payload.len(), logical_size, limit, |out| {
            out.copy_from_slice(payload);
            Ok(out.len())
        })
    }

    #[test]
    fn windows_mime_checks_limits_after_validating_bounded_zero_padding() {
        let mime = "application/octet-stream";
        let empty = length_record(mime, 0).unwrap();
        assert!(windows_read(mime, &empty, &[0; 16], 0).unwrap().is_empty());

        let record = length_record(mime, 2).unwrap();
        let padded = [42, 0, 0, 0];
        assert_eq!(windows_read(mime, &record, &padded, 2).unwrap(), [42, 0]);
        for attempt in [
            windows_read(mime, &record, &padded, 1),
            windows_read(mime, &record, &[42, 0, 7, 0], 2),
            windows_read("application/other", &record, &padded, 2),
        ] {
            assert!(matches!(attempt, Err(ReadError::PayloadTooLarge)));
        }
        assert!(matches!(
            read_payload(PAYLOAD_PADDING_MAX + 1, Some(0), 0, |_| {
                panic!("unbounded padding must not be copied");
            }),
            Err(ReadError::PayloadTooLarge)
        ));
    }

    #[test]
    fn windows_publish_validation_rejects_empty_oversized_duplicate_and_invalid_utf8_before_mutating()
     {
        assert_eq!(
            build_length_records(&[], true),
            Err(ReadError::ContentUnavailable)
        );
        assert_eq!(
            build_length_records(&[("", b"x")], false),
            Err(ReadError::Unsupported)
        );
        assert_eq!(
            build_length_records(&[("application/x\0bad", b"x")], false),
            Err(ReadError::Unsupported)
        );
        assert_eq!(
            build_length_records(
                &[
                    ("application/vnd.test", b"a"),
                    ("APPLICATION/VND.TEST", b"b"),
                ],
                true
            ),
            Err(ReadError::Unsupported)
        );
        let over_255 = format!("application/{}", "x".repeat(250));
        assert_eq!(
            build_length_records(&[(over_255.as_str(), b"x")], false),
            Err(ReadError::PayloadTooLarge)
        );
        let max_a = format!(
            "{}/{}",
            "a".repeat(MIME_LABEL_MAX),
            "b".repeat(MIME_LABEL_MAX)
        );
        let max_b = format!(
            "{}/{}",
            "c".repeat(MIME_LABEL_MAX),
            "d".repeat(MIME_LABEL_MAX)
        );
        assert_eq!(
            build_length_records(&[(max_a.as_str(), b"1"), (max_b.as_str(), b"2")], true),
            Err(ReadError::PayloadTooLarge)
        );
        assert!(matches!(
            build_length_records(&[("text/plain", &[0xff])], true),
            Err(ReadError::Native(_))
        ));
    }
}
