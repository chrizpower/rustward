pub const VERSION: &str = env!("RUSTWARD_VERSION");

pub mod admission;
#[cfg(target_os = "linux")]
pub mod capture;
pub mod config;
#[cfg(target_os = "linux")]
pub mod controller;
#[cfg(target_os = "linux")]
pub mod dispatch;
#[cfg(target_os = "linux")]
pub(crate) mod installation;
#[cfg(target_os = "linux")]
mod isolation;
#[cfg(target_os = "linux")]
mod native;
#[cfg(target_os = "linux")]
pub mod repository;
#[cfg(target_os = "linux")]
pub mod review;
#[cfg(target_os = "linux")]
pub mod runtime;
pub mod safety;
#[cfg(target_os = "linux")]
pub mod service;

#[cfg(target_os = "linux")]
pub mod supervision;
#[cfg(target_os = "linux")]
pub mod systemd;

#[cfg(target_os = "linux")]
pub mod launcher;

#[cfg(target_os = "linux")]
mod telemetry;

#[cfg(target_os = "linux")]
pub mod credentials {
    pub mod pipe;
    pub(crate) mod provider;
}
