#![cfg_attr(not(feature = "desktop"), allow(dead_code))]

mod docker;
mod error;
mod models;
mod snapshots;
mod storage;

#[cfg(feature = "desktop")]
mod app;

#[cfg(feature = "desktop")]
pub use app::run;
