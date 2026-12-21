use std::sync::Arc;

use fret_compiler::{Severity, StreamingCompiler};
use fret_syntax::{ParseLimits, StreamingPrefix, parse, prepare_streaming_prefix};

use crate::MAX_INPUT_BYTES;

pub fn streaming_prefix(input: &[u8]) -> Option<StreamingPrefix> {
    if input.len() > MAX_INPUT_BYTES {
        return None;
    }
    // A byte chunk can end inside a scalar. Feed the contiguous UTF-8 prefix.
    let source = std::str::from_utf8(input).unwrap_or_else(|error| {
        std::str::from_utf8(&input[..error.valid_up_to()]).expect("validated UTF-8 prefix")
    });
    let prepared = prepare_streaming_prefix(source);
    let parsed = parse(&prepared.source);
    assert!(parsed.is_ok(), "{source:?}: {:?}", parsed.diagnostics());
    assert_eq!(parsed.revision(), Some("1"));
    assert!(source.is_char_boundary(prepared.safe_len));
    assert!(prepared.source.starts_with(&source[..prepared.safe_len]));
    assert_eq!(prepared.truncated_tail, prepared.safe_len < source.len());
    assert!(prepared.open_spans.iter().all(|span| {
        span.start_byte < span.end_byte
            && span.end_byte <= prepared.safe_len
            && source.is_char_boundary(span.start_byte)
            && source.is_char_boundary(span.end_byte)
    }));
    assert!(
        prepared
            .open_spans
            .windows(2)
            .all(|pair| pair[0].start_byte <= pair[1].start_byte)
    );

    let max_depth = ParseLimits::default().max_depth;
    assert!(prepared.auto_closed_delimiters <= max_depth);
    assert!(prepared.stats.parse_attempts <= 3);
    // Each attempt lexes the retained prefix and parses up to that many bytes
    // plus a delimiter suffix. Quotes can add a following newline.
    assert!(prepared.stats.scanned_bytes <= 3 * (2 * source.len() + 2 * max_depth + 2));
    assert!(prepared.stats.metadata_elements <= 8 * prepared.source.len());

    let mut compiler = StreamingCompiler::new();
    let split = source.floor_char_boundary(source.len() / 2);
    let first = compiler.push_chunk(&source[..split]);
    let second = compiler.push_chunk(&source[split..]);
    for (outcome, buffered) in [(&first, split), (&second, source.len())] {
        let progress = &outcome.progress;
        assert_eq!(progress.buffered_len, buffered);
        assert!(progress.compile_attempts <= 2);
        assert!(progress.safe_len <= buffered && source.is_char_boundary(progress.safe_len));
        assert!(progress.attempted_safe_len <= buffered);
        if let Some(output) = &outcome.output {
            assert!(output.fretb.is_some());
            assert!(
                output
                    .diagnostics
                    .iter()
                    .all(|diagnostic| diagnostic.severity != Severity::Error)
            );
        }
    }
    assert_eq!(second.progress.attempted_safe_len, prepared.safe_len);
    assert!(second.progress.safe_len >= first.progress.safe_len);
    if let Some(previous) = &first.output {
        let current = second
            .output
            .as_ref()
            .expect("published snapshot remains available");
        if second.progress.used_fallback_snapshot {
            assert!(Arc::ptr_eq(previous, current));
        }
    }
    Some(prepared)
}
