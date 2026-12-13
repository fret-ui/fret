pub(crate) mod gpu;
pub(crate) mod text_effect;

pub(crate) fn valid_filter(value: &crate::UiValue) -> bool {
    gpu::valid("filter", value) == Some(true)
}
