use std::ffi::OsString;

use crate::{
    CliResult,
    semver_check::{self, Contract},
};

pub(super) const USAGE: &str = "Usage: fret api-check <new> --baseline <old> [--format human|compact|json]
       fret api-check <old> <new> [--format human|compact|json]
       fret api-check <lib> (--write-baseline <path> | --emit-snapshot)

Library inputs accept package directories, fret.toml, or public facade .fret files. A baseline also accepts snapshot JSON.
Relative input and snapshot paths are resolved from --root when supplied.
Package sources accept --root <dir>, --package @org/pkg=<dir>, --builtin, and --catalog <path>.";

pub(super) fn run(args: impl Iterator<Item = OsString>) -> CliResult<bool> {
    semver_check::run_contract(Contract::Library, args)
}
