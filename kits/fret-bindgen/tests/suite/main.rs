#![deny(warnings)]
#![forbid(unsafe_code)]

type Level = i64;

mod accessors;
mod contracts;
mod empty;
mod generate;
mod navigation;
mod push_constants;
pub mod readme;
mod showcase;
#[path = "../support/mod.rs"]
mod support;
mod symbol_index;
mod typed;
mod unified;
pub mod wide_tuples;
mod write_if_changed;
