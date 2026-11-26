//! Model Context Protocol (MCP) server for the Gustave CAD suite.
//!
//! Tools are **generated from the operation registry** (ADR-0009): each operation
//! `core.object.create` becomes the tool `core_object_create`, with the operation's JSON
//! Schema as `inputSchema`, its description, and annotations derived from its risk level.
//! Every tool also accepts an optional `dry_run` boolean and an optional `document` (the
//! target among the open documents, ADR-0043).
//!
//! Besides the operations, the server offers the tools of the session: `documents_list`,
//! `documents_active`, `documents_open`, `documents_create`, `documents_save`,
//! `documents_close` and `permissions_get` (read only: no tool changes the permissions).
//!
//! The documents live in a [`Backend`]: files on disk ([`FileBackend`], headless), or the
//! documents open in a running application (`gustave-shell`). Paths are confined to the
//! working folders of the backend ([`gustave_api::WorkspaceRoots`]); operations beyond the
//! user's [`AiPolicy`] are confirmed by the user ([`Backend::confirm`]) or refused.
//!
//! Transports: newline-delimited JSON-RPC 2.0 over stdio ([`McpServer::serve`]), over the
//! local socket of a running application ([`socket`]), or streamable HTTP
//! ([`McpServer::serve_http`]).

pub mod backend;
pub mod policy;
mod server;
pub mod socket;

pub use backend::{Backend, Call, DocInfo, FileBackend, JournalEntry, display_name, scope_for};
pub use policy::{AiPolicy, ConfirmRequest, Confirmation, Decision, Profile, SharedPolicy};
pub use server::{
    McpServer, PROTOCOL_VERSIONS, is_document_path, is_hidden_op, risk_name, tool_name,
};
pub use socket::generate_token;

#[cfg(test)]
mod tests;
