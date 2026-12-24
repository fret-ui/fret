use fret_core::layout::Direction;
use fret_data::i18n::{PseudoLocalizer, document_direction};

#[test]
fn document_direction_respects_the_explicit_script() {
    for (tag, expected) in [
        (None, Direction::Ltr),
        (Some("AR-eg"), Direction::Rtl),
        (Some("ar_Latn_EG"), Direction::Ltr),
        (Some("pa-Arab-PK"), Direction::Rtl),
        (Some("en-US"), Direction::Ltr),
    ] {
        assert_eq!(document_direction(tag), expected);
    }
}

#[test]
fn pseudo_text_expands_visible_characters_by_35_percent() {
    let localized = PseudoLocalizer::transform("Hello world, friend!", Direction::Ltr);
    let content = localized
        .strip_prefix('[')
        .unwrap()
        .strip_suffix(']')
        .unwrap();
    assert_eq!(content.chars().count(), 27);
    assert!(content.starts_with("Ħéļļö ŵöŕļð, ƒŕîéñð!"));
    assert_eq!(PseudoLocalizer::transform("", Direction::Ltr), "");
}

#[test]
fn mirrored_text_has_a_balanced_bidi_override_for_each_paragraph() {
    assert_eq!(
        PseudoLocalizer::transform("A\nB", Direction::Rtl),
        "[\u{202e}Å\u{202c}\n\u{202e}Ɓ~\u{202c}]"
    );
}
