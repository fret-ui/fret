//! Pure lint predicates shared by both compiler pipelines.
pub(crate) fn logical_length(property: &str) -> bool {
    use BuiltinProp::*;
    use fret_loader::schema::BuiltinProp;
    matches!(
        BuiltinProp::from_name(property),
        Some(
            W | H
                | Size
                | Len
                | Min
                | Max
                | Pad
                | Padding
                | PadX
                | PadY
                | PadStart
                | PadEnd
                | PadTop
                | PadBottom
                | Gap
                | GapX
                | GapY
                | RowGap
                | ColumnGap
                | Margin
                | MarginX
                | MarginY
                | MarginStart
                | MarginEnd
                | MarginTop
                | MarginBottom
                | Inset
                | InsetStart
                | InsetEnd
                | InsetTop
                | InsetBottom
                | Radius
                | RadiusTopStart
                | RadiusTopEnd
                | RadiusBottomStart
                | RadiusBottomEnd
                | FitTolerance
                | Cols
                | Rows
                | OffsetX
                | OffsetY
        )
    ) || matches!(
        property,
        "min_w" | "min_h" | "max_w" | "max_h" | "row_extent" | "col_extent" | "extent"
    )
}

pub(crate) fn builtin_role(tag: &str) -> Option<&'static str> {
    let tag = tag.rsplit("::").next()?.to_ascii_lowercase();
    Some(match tag.as_str() {
        "button" | "basebutton" | "base_button" | "iconbutton" | "icon_button" => "button",
        "checkbox" | "check_box" => "checkbox",
        "switch" | "toggle" => "switch",
        "slider" | "scrubnumber" | "scrub_number" => "slider",
        "textinput" | "text_input" | "secrettextinput" | "secret_text_input" | "textbox" => {
            "textbox"
        }
        "combobox" | "combo_box" => "combobox",
        "radiobutton" | "radio_button" => "radio",
        "tab" | "tabbutton" => "tab",
        _ => return None,
    })
}

pub(crate) fn human_copy(text: &str) -> bool {
    let text = text.trim();
    if !text.bytes().any(|c| c.is_ascii_alphabetic()) || text.len() < 2 {
        return false;
    }
    if text.contains(['/', '\\', '_', '@']) {
        return false;
    }
    if text.contains(char::is_whitespace) {
        return true;
    }
    if text.trim_end_matches(['.', ':']).contains(['.', '-', ':']) {
        return false;
    }
    // Exclude non-translatable technical acronyms/color-space tokens (e.g. HSV, OKHSL, EV, sRGB,
    // OKLab) and universal SI/layout unit symbols (e.g. mm, px, dp).
    if text
        .bytes()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return false;
    }
    if text.bytes().skip(1).any(|c| c.is_ascii_uppercase()) {
        return false;
    }
    if matches!(
        text,
        "mm" | "cm" | "px" | "dp" | "em" | "ms" | "hz" | "kb" | "mb" | "gb" | "db" | "fps"
    ) {
        return false;
    }
    true
}

pub(crate) fn conditional_human_copy(text: &str) -> bool {
    let text = text.trim();
    let format_label = text.split('·').map(str::trim).all(|token| {
        matches!(token, "Hex" | "hex" | "sRGB" | "OKLab")
            || !token.is_empty()
                && token
                    .bytes()
                    .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    });
    if format_label
        || text.starts_with('{') && text.ends_with('}') && !text.contains(char::is_whitespace)
        || text.strip_prefix('%').is_some_and(|format| {
            format.as_bytes().split_last().is_some_and(|(last, flags)| {
                b"diufegxXosc".contains(last)
                    && flags
                        .iter()
                        .all(|flag| flag.is_ascii_digit() || b".+-#".contains(flag))
            })
        })
    {
        return false;
    }
    human_copy(text)
        || (!text.contains(['/', '\\', '_', '@'])
            && text.chars().any(|c| !c.is_ascii() && c.is_alphabetic())
            && text.chars().filter(|c| c.is_alphabetic()).take(2).count() == 2)
}

pub(crate) const UI_COPY_ARGS: &[&str] = &[
    "label",
    "title",
    "description",
    "placeholder",
    "a11y_label",
    "a11y_description",
    "aria_description",
    "tooltip",
    "empty_label",
    "cancel_label",
    "confirm_label",
    "close_label",
    "loading_text",
];

use crate::{PackageManifest, PackageRole};
fn rtl_locale(locale: &str) -> bool {
    let mut parts = locale.split('-');
    let language = parts.next().unwrap_or_default().to_ascii_lowercase();
    if let Some(script) = parts
        .take_while(|part| part.len() > 1)
        .find(|part| part.len() == 4 && part.bytes().all(|b| b.is_ascii_alphabetic()))
    {
        return matches!(
            script.to_ascii_lowercase().as_str(),
            "arab" | "hebr" | "thaa" | "syrc" | "nkoo" | "adlm" | "rohg" | "mand" | "samr"
        );
    }
    matches!(
        language.as_str(),
        "ar" | "arc"
            | "ckb"
            | "dv"
            | "fa"
            | "he"
            | "iw"
            | "ks"
            | "nqo"
            | "ps"
            | "sd"
            | "syr"
            | "ug"
            | "ur"
            | "yi"
    )
}

pub(crate) fn rtl_package(manifest: &PackageManifest) -> bool {
    manifest.role == PackageRole::Library
        || manifest.i18n.as_ref().is_some_and(|i18n| {
            i18n.locales.iter().any(|locale| rtl_locale(locale))
                || i18n
                    .canonical
                    .rsplit('/')
                    .next()
                    .and_then(|file| file.strip_suffix(".ftl"))
                    .is_some_and(rtl_locale)
        })
}
