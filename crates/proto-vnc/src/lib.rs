//! RFB (VNC) client for Halo, including Apple Screen Sharing's ARD sign-in.
#![forbid(unsafe_code)]

pub mod auth;
pub mod decode;
pub mod input;
pub mod messages;
