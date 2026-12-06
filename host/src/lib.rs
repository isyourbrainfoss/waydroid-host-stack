//! Library half of the `waydroid-bt-host` package.
//!
//! The Bluetooth bridge crate root is `src/main.rs`. This library holds the
//! GNSS on-demand pieces so they can be unit-tested without a D-Bus session.

pub mod gnss;
