//! MIME representations on the general macOS pasteboard.
use objc2::{rc::autoreleasepool, runtime::ProtocolObject};
use objc2_app_kit::{NSPasteboard, NSPasteboardItem};
use objc2_foundation::{NSArray, NSData, NSString};

/// Native image types in preferred read order.
pub const IMAGE_TYPES: [&str; 2] = ["public.png", "public.tiff"];

/// Pasteboard read failures that callers can distinguish when choosing a fallback.
#[derive(Debug, PartialEq, Eq)]
pub enum ReadError {
    /// The pasteboard has no data for this type.
    ContentUnavailable,
    /// The requested operation is unsupported.
    Unsupported,
    /// The representation exceeds the caller's byte budget.
    PayloadTooLarge,
    /// The native service reported a failure.
    Native(String),
}

/// Read a MIME or native type (falling back to its macOS UTI alias when distinct),
/// checking its length before copying bytes.
pub fn get(name: &str, limit: usize) -> Result<Vec<u8>, ReadError> {
    autoreleasepool(|_| {
        let board = NSPasteboard::generalPasteboard();
        let native = native_type(name);
        let data = board.dataForType(&NSString::from_str(name)).or_else(|| {
            (native != name)
                .then(|| board.dataForType(&NSString::from_str(native)))
                .flatten()
        });
        copy_data(data.as_deref(), limit)
    })
}

fn copy_data(data: Option<&NSData>, limit: usize) -> Result<Vec<u8>, ReadError> {
    let data = data.ok_or(ReadError::ContentUnavailable)?;
    if data.length() > limit {
        return Err(ReadError::PayloadTooLarge);
    }
    Ok(data.to_vec())
}

fn native_type(mime: &str) -> &str {
    match mime {
        "text/plain" => "public.utf8-plain-text",
        "text/html" => "public.html",
        "image/png" => IMAGE_TYPES[0],
        other => other,
    }
}

/// Check advertised types without fetching data. `image/*` accepts PNG or TIFF.
pub fn has(mime: &str) -> bool {
    autoreleasepool(|_| {
        let Some(types) = NSPasteboard::generalPasteboard().types() else {
            return false;
        };
        let contains = |name| types.containsObject(&NSString::from_str(name));
        match mime {
            "image/*" => IMAGE_TYPES.into_iter().any(contains),
            other => {
                let native = native_type(other);
                contains(other) || (native != other && contains(native))
            }
        }
    })
}

/// Publish all representations and their native aliases as one pasteboard item.
/// The pasteboard is cleared only after the item accepts every representation.
pub fn set_all(formats: &[(&str, &[u8])]) -> Result<(), String> {
    autoreleasepool(|_| {
        let item = NSPasteboardItem::new();
        for &(mime, bytes) in formats {
            let name = native_type(mime);
            let data = NSData::with_bytes(bytes);
            if !item.setData_forType(&data, &NSString::from_str(mime))
                || name != mime && !item.setData_forType(&data, &NSString::from_str(name))
            {
                return Err("NSPasteboardItem rejected the representation".into());
            }
        }
        let items = NSArray::from_retained_slice(&[ProtocolObject::from_retained(item)]);
        let board = NSPasteboard::generalPasteboard();
        board.clearContents();
        if board.writeObjects(&items) {
            Ok(())
        } else {
            Err("NSPasteboard rejected the item".into())
        }
    })
}

#[test]
fn missing_and_oversized_representations_are_distinct() {
    autoreleasepool(|_| {
        let data = NSData::with_bytes(b"abc");
        assert_eq!(copy_data(None, 0), Err(ReadError::ContentUnavailable));
        assert_eq!(copy_data(Some(&data), 2), Err(ReadError::PayloadTooLarge));
        assert_eq!(copy_data(Some(&data), 3).unwrap(), b"abc");
    });
}

#[test]
fn standard_representations_have_native_aliases() {
    assert_eq!(native_type("text/plain"), "public.utf8-plain-text");
    assert_eq!(native_type("text/html"), "public.html");
    assert_eq!(native_type("image/png"), "public.png");
    assert_eq!(native_type("application/custom"), "application/custom");
}
