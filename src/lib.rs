//! Ibexx: a transactional agent harness.
//!
//! The kernel is deliberately small. Everything an agent does is one of:
//!
//! * a tool call, labelled with an [`effects::Effect`] and passed through a gate;
//! * a record appended to the [`eventlog::EventLog`];
//! * a content-addressed snapshot of the workspace in the [`snapshot::Store`];
//! * a charge against a [`budget::Budget`].
//!
//! The agent loop in [`agent`] is one policy built on those parts. It can be
//! replaced without touching the kernel. [`climb`] is a second one: a
//! hill-climbing loop that keeps an attempt only if a score improves, or,
//! where the goal has no number, only if a [`judge`] finds it closer to the task.

pub mod agent;
pub mod allowed;
pub mod auth;
pub mod budget;
pub mod climb;
pub mod commands;
pub mod consult;
pub mod delegate;
pub mod diff;
pub mod effects;
pub mod eventlog;
pub mod flags;
pub mod goal;
pub mod home;
pub mod hooks;
pub mod interrupt;
pub mod jobs;
pub mod judge;
pub mod lsp;
pub mod mcp;
pub mod memory;
pub mod model;
pub mod nav;
pub mod noticed;
pub mod outside;
pub mod providers;
pub mod sandbox;
pub mod script;
pub mod sessions;
pub mod settings;
pub mod skills;
pub mod snapshot;
pub mod standing;
pub mod status;
pub mod tools;
pub mod topo;
pub mod update;
pub mod web;
