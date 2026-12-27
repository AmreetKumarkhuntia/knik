//! Workflows: DAGs of nodes, run on demand or by schedules written in natural language.

mod error;
pub mod functions;
pub mod schedule_service;
mod scheduler;
pub mod workflow_service;

pub use error::WorkflowError;
pub use scheduler::{AiClientFactory, Scheduler};
