//! The restic download against a local HTTPS server (ADR-0038, FR-AG-11, NFR-SEC-06).

#![allow(clippy::expect_used)]

#[cfg(unix)]
mod control_plane;
mod http;
#[cfg(unix)]
mod install;
#[cfg(unix)]
mod real_download;
mod server;
