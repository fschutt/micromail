//! The C API of micromail as a static and a shared library.
//!
//! The functions are defined in `micromail::c_api`, behind the feature `c-api`. This crate links them
//! into the libraries that C programs use.
//!
//! ```text
//! cargo build --release -p micromail-ffi
//! ```

pub use micromail::c_api::*;
