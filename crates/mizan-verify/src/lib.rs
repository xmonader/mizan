//! Mizan static verifier (in progress): program model, verification IR and VC generation.
#![allow(clippy::result_unit_err)]
pub mod lower;
pub mod prog;
pub mod smt;
pub mod vcgen;
