use crate::UiValue;
use crate::schema::material::UniformField;
use UiValue::Null;
use fret_render::{AxisStretchMode, ColorMatrix};

pub(super) fn valid(name: &str, value: &UiValue) -> Option<bool> {
    if let Some(field) = UniformField::from_key(name) {
        return Some(field.accepts(value));
    }
    Some(match name {
        "filter" => filter(value).is_some(),
        "backdrop-saturation" => saturation(value).is_some(),
        "nine-slice-x" | "nine-slice-y" => stretch(value).is_some(),
        "omit-center" | "radial-clockwise" => *value == Null || value.as_bool().is_some(),
        "radial-fill" => *value == Null || ratio(value).is_some(),
        "radial-start-angle" => angle(value).is_some(),
        _ => return None,
    })
}

fn scalar(value: &UiValue) -> Option<f32> {
    let number = match value {
        UiValue::I64(number) => *number as f32,
        UiValue::F64(number) => *number as f32,
        _ => return None,
    };
    number.is_finite().then_some(number)
}

fn finite(text: &str) -> Option<f32> {
    let number = text.parse::<f32>().ok()?;
    number.is_finite().then_some(number)
}

fn ratio(value: &UiValue) -> Option<f32> {
    scalar(value).filter(|number| (0.0..=1.0).contains(number))
}

fn saturation(value: &UiValue) -> Option<f32> {
    if *value == Null {
        return Some(1.0);
    }
    scalar(value).filter(|&number| number >= 0.0)
}

fn stretch(value: &UiValue) -> Option<AxisStretchMode> {
    Some(match (value, value.as_str()) {
        (Null, _) | (_, Some("stretch")) => AxisStretchMode::Stretch,
        (_, Some("tile")) => AxisStretchMode::Tile,
        (_, Some("tile-fit")) => AxisStretchMode::TileFit,
        _ => return None,
    })
}

fn angle(value: &UiValue) -> Option<f32> {
    match value {
        Null => Some(0.0),
        UiValue::Str(angle) => parse_angle(angle.trim()),
        _ => scalar(value),
    }
}

fn parse_angle(text: &str) -> Option<f32> {
    if let Some(degrees) = text.strip_suffix("deg") {
        return Some(finite(degrees)?.to_radians());
    }
    finite(text.strip_suffix("rad").unwrap_or(text))
}

pub(crate) fn parse_color_matrix(source: &str) -> Option<Option<ColorMatrix>> {
    let mut source = source.trim();
    if source == "none" {
        return Some(None);
    }
    if source.is_empty() {
        return None;
    }
    let mut matrix = ColorMatrix::IDENTITY;
    while !source.is_empty() {
        let (name, rest) = source.split_once('(')?;
        let (argument, rest) = rest.split_once(')')?;
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return None;
        }
        let argument = argument.trim();
        let component = if name == "hue-rotate" {
            ColorMatrix::hue_rotate(parse_angle(argument)?)
        } else {
            let amount = match argument.strip_suffix('%') {
                Some(percent) => finite(percent)? / 100.0,
                None => finite(argument)?,
            };
            if amount < 0.0 {
                return None;
            }
            match name {
                "grayscale" => ColorMatrix::grayscale(amount),
                "saturate" => ColorMatrix::saturate(amount),
                "brightness" => ColorMatrix::brightness(amount),
                "contrast" => ColorMatrix::contrast(amount),
                "sepia" => ColorMatrix::sepia(amount),
                _ => return None,
            }
        };
        matrix = component.concat(matrix);
        source = rest.trim_start();
    }
    matrix
        .rows
        .iter()
        .flatten()
        .all(|value| value.is_finite())
        .then_some((matrix != ColorMatrix::IDENTITY).then_some(matrix))
}

fn filter(value: &UiValue) -> Option<Option<ColorMatrix>> {
    if *value == Null {
        return Some(None);
    }
    parse_color_matrix(value.as_str()?)
}
