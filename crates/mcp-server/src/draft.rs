//! Isolated named draft sessions (`DraftStore`) allowing multi-step AI or MCP edits to be
//! staged without touching the live timeline and then committed as **1 atomic Undo step**.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};

use project_model::{ClipId, Project, ProjectHistory};

use crate::tools::McpToolError;

static DRAFT_SEQ: AtomicU64 = AtomicU64::new(1);

/// A single isolated draft timeline with its own local [`ProjectHistory`].
#[derive(Debug, Clone)]
pub struct DraftEntry {
    pub history: ProjectHistory,
    pub base_revision: u64,
    pub calls: usize,
}

/// Manages active named draft sessions for both external MCP clients (`?draft=<token>`) and
/// internal `magic-agent` runs.
#[derive(Debug, Default)]
pub struct DraftStore {
    entries: HashMap<String, DraftEntry>,
}

impl DraftStore {
    /// Creates an empty [`DraftStore`].
    pub fn new() -> Self {
        Self {
            entries: HashMap::new(),
        }
    }

    /// Starts a new isolated draft cloned from `live_project`, returning its draft token.
    ///
    /// If `token` is `None` or blank, generates a unique token automatically.
    pub fn begin_draft(
        &mut self,
        token: Option<String>,
        live_project: &Project,
        base_revision: u64,
    ) -> String {
        let resolved = token
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
            .unwrap_or_else(|| {
                let seq = DRAFT_SEQ.fetch_add(1, Ordering::Relaxed);
                let suffix = ClipId::new();
                let short = &suffix.as_str()[..8];
                format!("draft-{seq}-{short}")
            });

        self.entries.insert(
            resolved.clone(),
            DraftEntry {
                history: ProjectHistory::new(live_project.clone()),
                base_revision,
                calls: 0,
            },
        );
        resolved
    }

    /// Borrows an active draft entry by token.
    pub fn get(&self, token: &str) -> Option<&DraftEntry> {
        self.entries.get(token)
    }

    /// Mutably borrows an active draft entry by token.
    pub fn get_mut(&mut self, token: &str) -> Option<&mut DraftEntry> {
        self.entries.get_mut(token)
    }

    /// Returns `true` if a draft with `token` is active.
    pub fn contains(&self, token: &str) -> bool {
        self.entries.contains_key(token)
    }

    /// Number of currently active drafts.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when there are no active drafts.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Commits the final state of draft `token` into `live_history` as **1 atomic Undo step**
    /// (only if the draft actually differs from `live_history.current()`), removing the draft.
    ///
    /// Returns `Ok(changed)` where `changed == true` means a new Undo entry was pushed onto
    /// `live_history`.
    pub fn commit_draft(
        &mut self,
        token: &str,
        live_history: &mut ProjectHistory,
        label: &str,
    ) -> Result<bool, McpToolError> {
        let entry = self
            .entries
            .get(token)
            .ok_or_else(|| McpToolError::DraftNotFound(token.to_string()))?;
        let live_revision = live_history.current_revision();
        if entry.base_revision != live_revision {
            return Err(McpToolError::OperationFailed(format!(
                "draft '{token}' was opened at revision {} but the live project is now at revision {live_revision}; commit refused so newer edits are not overwritten",
                entry.base_revision
            )));
        }
        let entry = self
            .entries
            .remove(token)
            .ok_or_else(|| McpToolError::DraftNotFound(token.to_string()))?;

        let final_project = (**entry.history.current()).clone();
        let changed = final_project != **live_history.current();
        if changed {
            let clean_label = if label.trim().is_empty() {
                "Draft edit"
            } else {
                label.trim()
            };
            live_history.commit(final_project, clean_label);
        }
        Ok(changed)
    }

    /// Discards an active draft without modifying the live project.
    pub fn discard_draft(&mut self, token: &str) -> bool {
        self.entries.remove(token).is_some()
    }
}
