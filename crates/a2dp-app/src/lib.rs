//! A2DP Receiver application library.
//!
//! The worker actor lives here so it can be unit-tested against a mock platform
//! and composed by the binary. UI and tray integration arrive in APP-02..APP-06.

#![forbid(unsafe_code)]

pub mod app_host;
pub mod ui;
pub mod version_info;
pub mod worker;
