use fret_core::text::TextEffect;
use smallvec::SmallVec;

pub(crate) fn parse_str(source: &str) -> Option<Option<TextEffect>> {
    let source = source.trim();
    if source == "none" {
        return Some(None);
    }
    let (name, arguments) = source.strip_suffix(')')?.split_once('(')?;
    let mut numbers = SmallVec::<[f32; 3]>::new();
    for argument in arguments.split(',') {
        let number = argument.trim().parse::<f32>().ok()?;
        if !number.is_finite() || numbers.len() == 3 {
            return None;
        }
        numbers.push(number);
    }
    use TextEffect::*;
    Some(Some(match (name, numbers.as_slice()) {
        ("wave", &[amplitude, frequency, speed]) => Wave {
            amplitude,
            frequency,
            speed,
        },
        ("shake", &[amplitude, frequency, speed]) => Shake {
            amplitude,
            frequency,
            speed,
        },
        ("shake", &[amplitude, speed]) => Shake {
            amplitude,
            frequency: 0.0,
            speed,
        },
        ("pulse", &[min_alpha, speed]) if (0.0..=1.0).contains(&min_alpha) => {
            Pulse { min_alpha, speed }
        }
        ("fade", &[speed, span_chars]) if span_chars > 0.0 => Fade { speed, span_chars },
        ("rainbow", &[speed, frequency]) => Rainbow { speed, frequency },
        ("rainbow", &[speed]) => Rainbow {
            speed,
            frequency: 0.1,
        },
        ("jitter", &[amplitude, rate_hz]) if rate_hz >= 0.0 => Jitter { amplitude, rate_hz },
        _ => return None,
    }))
}
