use fret_core::layout::{CalcLengths, Length};

use crate::UiValue;

pub(crate) fn valid_calc_length(text: &str) -> bool {
    text.starts_with("calc(") && CalcLengths::is_valid_text(text)
}

fn fraction(text: &str) -> bool {
    text.strip_suffix("fr")
        .and_then(|value| value.parse::<f32>().ok())
        .is_some_and(|value| value.is_finite() && value >= 0.0)
}

fn minmax_bounds(text: &str) -> Option<(&str, &str)> {
    let args = text.strip_prefix("minmax(")?.strip_suffix(')')?;
    let mut depth = 0_usize;
    let comma = args.find(|ch| match ch {
        '(' => {
            depth += 1;
            false
        }
        ')' => {
            depth = depth.saturating_sub(1);
            false
        }
        ',' => depth == 0,
        _ => false,
    })?;
    Some((args[..comma].trim(), args[comma + 1..].trim()))
}

fn nonnegative_length(length: Length) -> bool {
    match length {
        Length::Px(amount)
        | Length::Percent(amount)
        | Length::Vw(amount)
        | Length::Vh(amount)
        | Length::Vmin(amount)
        | Length::Vmax(amount)
        | Length::Rem(amount) => amount >= 0.0,
        _ => false,
    }
}

fn track_keyword(text: &str) -> bool {
    matches!(text, "auto" | "min-content" | "max-content")
}

/// Checks the two string representations emitted for typed grid tracks.
pub(crate) fn valid_track_text(text: &str) -> bool {
    let breadth = |text, flex| {
        track_keyword(text)
            || flex && fraction(text)
            || valid_calc_length(text)
            || matches!(
                crate::blueprint::literal_string(text).flatten(),
                Some(UiValue::Length(length)) if nonnegative_length(length)
            )
    };
    fraction(text)
        || valid_calc_length(text)
        || minmax_bounds(text).is_some_and(|(low, high)| breadth(low, false) && breadth(high, true))
}
