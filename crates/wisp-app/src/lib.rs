//! Host-independent application services for Wisp clients.
//!
//! Hosts supply an existing store and snapshots of their live state. Services
//! return shared `wisp-dto` data without owning windows, an IPC transport, or
//! another database. Migrate services here one use case at a time.

#[cfg(feature = "svg")]
pub mod document_preview;
pub mod docx_review;
pub mod gpui_updates;
pub mod mandates;
pub mod molecules;
#[cfg(feature = "svg")]
pub mod notebook;
#[cfg(feature = "svg")]
mod notebook_gif;
pub mod project_context;
pub mod project_reader;
pub mod projects;
pub mod quick_actions;
pub mod research_graph;
pub mod session_archive;
pub mod session_export;
pub mod side_evidence;
pub mod side_question;
#[cfg(feature = "svg")]
pub mod svg;
#[cfg(feature = "svg")]
pub mod workbook;
