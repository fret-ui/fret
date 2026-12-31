#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &[u8]| {
    fret_fuzz::rich_doc::format_differential(input);
    let _ = fret_fuzz::rich_doc::replay(&input[..input.len().min(4096)]);
});
