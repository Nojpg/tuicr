//! Native GitCode PR review through the authenticated gc executable.

mod api;
mod diff;
mod gc;
mod models;
mod submit;
mod threads;

pub use gc::{
    GitCodeGcBackend, is_gitcode_remote_host, parse_gitcode_remote_url,
    parse_pull_request_target_gitcode,
};
pub use submit::GitCodeSubmitProgress;
