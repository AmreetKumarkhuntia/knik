//! PostgreSQL access: the connection pool, migrations, row models and one repository module per table group.
//!
//! The one service other services may use. Repositories return database errors; callers that must keep working
//! without Postgres degrade on `DbError`.

pub mod api_keys;
pub mod conversations;
pub mod executions;
pub mod migrations;
pub mod models;
mod pool;
pub mod schedules;
pub mod settings;
pub mod tool_groups;
pub mod users;
pub mod workflows;

pub use conversations::ConversationScope;
pub use models::*;
pub use pool::{DbError, DbResult, close, connect_to, initialize};
