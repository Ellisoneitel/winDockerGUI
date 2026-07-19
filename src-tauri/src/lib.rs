#![cfg_attr(not(feature = "desktop"), allow(dead_code))]

mod docker;
#[cfg(feature = "server")]
mod engine;
mod error;
mod models;
mod snapshots;
mod storage;

#[cfg(feature = "server")]
pub mod control;

#[cfg(feature = "desktop")]
mod app;

#[cfg(feature = "desktop")]
pub use app::run;
