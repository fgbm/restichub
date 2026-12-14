//! ResticHub agent.
//!
//! The agent registers with a one-time token (ADR-0032), keeps its identity in the protected
//! configuration directory (FR-AG-04), runs as an operating system service (FR-AG-01) and keeps a
//! permanent outbound stream to the control plane ([`stream`], FR-ID-07).

pub mod acl;
pub mod cli;
pub mod commands;
pub mod connection;
pub mod enroll;
pub mod exec;
pub mod http_get;
pub mod identity;
pub mod jobs;
pub mod journal;
pub mod keys;
pub mod log_spool;
pub mod logging;
pub mod machine_id;
pub mod openpgp;
mod output;
pub mod paths;
pub mod pem;
pub mod preflight;
pub mod program_repair;
pub mod repository_roots;
pub mod restic;
pub mod restic_control_plane;
pub mod restic_install;
pub mod restic_release;
pub mod restic_store;
mod restore_links;
pub mod restore_roots;
pub mod rotation;
pub mod scripts;
mod scrub;
pub mod self_install;
pub mod service;
pub mod setup;
pub mod stream;
pub mod trust;
pub mod update;
pub mod verify;
#[cfg(windows)]
mod winrepair;
#[cfg(windows)]
pub mod winsec;
