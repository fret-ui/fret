//! Shared `--backend` CLI flag parser for native desktop examples.

use std::ffi::OsString;

use fret_host::HostBackend;

const EXPECTED: &str = "auto, gpu, wgpu, or cpu";

/// Parses `--backend` from `std::env::args_os().skip(1)`, returning the selected
/// [`HostBackend`] together with all remaining arguments in order.
pub fn from_env() -> Result<(HostBackend, Vec<OsString>), String> {
    parse_args(std::env::args_os().skip(1))
}

/// Parses `--backend <value>` and `--backend=<value>` out of `args`, stripping the
/// flag so each example can continue parsing its own arguments unchanged.
pub fn parse_args<I, S>(args: I) -> Result<(HostBackend, Vec<OsString>), String>
where
    I: IntoIterator<Item = S>,
    S: Into<OsString>,
{
    let mut backend = HostBackend::Auto;
    let mut remaining = Vec::new();
    let mut iter = args.into_iter().map(Into::into);
    while let Some(arg) = iter.next() {
        if arg == "--" {
            remaining.push(arg);
            remaining.extend(iter);
            break;
        }
        if arg == "--backend" {
            let value = iter
                .next()
                .ok_or_else(|| format!("missing value for --backend (expected {EXPECTED})"))?;
            backend = parse_os_value(&value)?;
        } else if arg.as_encoded_bytes().starts_with(b"--backend=") {
            let text = arg
                .to_str()
                .ok_or_else(|| format!("invalid --backend value {arg:?} (expected {EXPECTED})"))?;
            backend = parse_value(text.strip_prefix("--backend=").unwrap_or_default())?;
        } else {
            remaining.push(arg);
        }
    }
    Ok((backend, remaining))
}

fn parse_os_value(value: &OsString) -> Result<HostBackend, String> {
    let text = value
        .to_str()
        .ok_or_else(|| format!("invalid --backend value {value:?} (expected {EXPECTED})"))?;
    parse_value(text)
}

fn parse_value(value: &str) -> Result<HostBackend, String> {
    if value.is_empty() {
        return Err(format!("missing value for --backend (expected {EXPECTED})"));
    }
    match value.to_ascii_lowercase().as_str() {
        "auto" => Ok(HostBackend::Auto),
        "gpu" | "wgpu" => Ok(HostBackend::Wgpu),
        "cpu" => Ok(HostBackend::Cpu),
        _ => Err(format!(
            "unknown --backend value `{value}` (expected {EXPECTED})"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_to_auto_when_absent() {
        let (backend, rest) = parse_args(["--headless"]).unwrap();
        assert_eq!(backend, HostBackend::Auto);
        assert_eq!(rest, vec![OsString::from("--headless")]);
    }

    #[test]
    fn parses_separate_backend_values() {
        for (raw, expected) in [
            ("auto", HostBackend::Auto),
            ("gpu", HostBackend::Wgpu),
            ("wgpu", HostBackend::Wgpu),
            ("cpu", HostBackend::Cpu),
            ("CPU", HostBackend::Cpu),
            ("WGPU", HostBackend::Wgpu),
        ] {
            let (backend, rest) = parse_args(["--backend", raw]).unwrap();
            assert_eq!(backend, expected, "raw={raw}");
            assert!(rest.is_empty());
        }
    }

    #[test]
    fn parses_equals_form_and_preserves_other_flags() {
        let (backend, rest) =
            parse_args(["--headless", "--backend=cpu", "--dump-dir", "out"]).unwrap();
        assert_eq!(backend, HostBackend::Cpu);
        assert_eq!(
            rest,
            vec![
                OsString::from("--headless"),
                OsString::from("--dump-dir"),
                OsString::from("out"),
            ]
        );
    }

    #[test]
    fn rejects_missing_backend_value() {
        let err = parse_args(["--backend"]).unwrap_err();
        assert!(err.contains("missing value"), "{err}");

        let empty_err = parse_args(["--backend="]).unwrap_err();
        assert!(empty_err.contains("missing value"), "{empty_err}");
    }

    #[test]
    fn rejects_unknown_backend_value() {
        let err = parse_args(["--backend", "vulkan"]).unwrap_err();
        assert!(err.contains("unknown --backend value"), "{err}");
        assert!(err.contains("vulkan"), "{err}");

        let inline_err = parse_args(["--backend=metal"]).unwrap_err();
        assert!(
            inline_err.contains("unknown --backend value"),
            "{inline_err}"
        );
        assert!(inline_err.contains("metal"), "{inline_err}");
    }

    #[test]
    fn stops_scanning_after_double_dash() {
        let (backend, rest) =
            parse_args(["--backend", "cpu", "--", "--backend", "gpu", "--headless"]).unwrap();
        assert_eq!(backend, HostBackend::Cpu);
        assert_eq!(
            rest,
            vec![
                OsString::from("--"),
                OsString::from("--backend"),
                OsString::from("gpu"),
                OsString::from("--headless"),
            ]
        );
    }
}
