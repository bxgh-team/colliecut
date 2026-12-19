use std::collections::VecDeque;
use std::sync::Arc;

use crate::model::Project;

/// Default maximum undo history depth.
pub const DEFAULT_MAX_HISTORY: usize = 200;

#[derive(Debug, Clone)]
struct HistoryEntry {
    project: Arc<Project>,
    revision: u64,
    label: String,
}

/// Provisional edit buffer that collects multiple mutations and commits them as one Undo step.
#[derive(Debug, Clone)]
pub struct DraftSession {
    base_revision: u64,
    draft: Project,
    label: String,
}

impl DraftSession {
    pub fn project(&self) -> &Project {
        &self.draft
    }

    pub fn project_mut(&mut self) -> &mut Project {
        &mut self.draft
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn set_label(&mut self, label: impl Into<String>) {
        self.label = label.into();
    }

    pub fn base_revision(&self) -> u64 {
        self.base_revision
    }

    pub fn into_project(self) -> Project {
        self.draft
    }
}

/// Immutable Copy-on-Write (`Arc<Project>`) undo/redo history with dirty tracking and draft sessions.
#[derive(Debug, Clone)]
pub struct ProjectHistory {
    undo_stack: VecDeque<HistoryEntry>,
    current: Arc<Project>,
    current_revision: u64,
    redo_stack: Vec<HistoryEntry>,
    saved_revision: u64,
    next_revision: u64,
    max_depth: usize,
}

impl ProjectHistory {
    /// Creates a clean history starting at `initial` with [`DEFAULT_MAX_HISTORY`] depth.
    pub fn new(initial: Project) -> Self {
        Self::with_max_depth(initial, DEFAULT_MAX_HISTORY)
    }

    /// Creates a clean history starting at `initial` with a custom maximum undo depth (`>= 1`).
    pub fn with_max_depth(initial: Project, max_depth: usize) -> Self {
        Self {
            undo_stack: VecDeque::new(),
            current: Arc::new(initial),
            current_revision: 0,
            redo_stack: Vec::new(),
            saved_revision: 0,
            next_revision: 1,
            max_depth: max_depth.max(1),
        }
    }

    pub fn current(&self) -> &Arc<Project> {
        &self.current
    }

    pub fn current_revision(&self) -> u64 {
        self.current_revision
    }

    pub fn max_depth(&self) -> usize {
        self.max_depth
    }

    /// Commits a new project snapshot with a user-facing label, clearing the redo stack.
    pub fn commit(&mut self, next: Project, label: impl Into<String>) -> &Arc<Project> {
        self.commit_arc(Arc::new(next), label)
    }

    /// Commits an existing `Arc<Project>` snapshot with a label, clearing the redo stack.
    pub fn commit_arc(&mut self, next: Arc<Project>, label: impl Into<String>) -> &Arc<Project> {
        let prev = std::mem::replace(&mut self.current, next);
        let prev_rev = self.current_revision;
        self.current_revision = self.next_revision;
        self.next_revision = self.next_revision.saturating_add(1);

        self.undo_stack.push_back(HistoryEntry {
            project: prev,
            revision: prev_rev,
            label: label.into(),
        });
        while self.undo_stack.len() > self.max_depth {
            self.undo_stack.pop_front();
        }
        self.redo_stack.clear();
        &self.current
    }

    /// Steps backward one snapshot, returning the restored `Arc<Project>` if available.
    pub fn undo(&mut self) -> Option<&Arc<Project>> {
        let entry = self.undo_stack.pop_back()?;
        let future = std::mem::replace(&mut self.current, entry.project);
        let future_rev = self.current_revision;
        self.current_revision = entry.revision;
        self.redo_stack.push(HistoryEntry {
            project: future,
            revision: future_rev,
            label: entry.label,
        });
        Some(&self.current)
    }

    /// Steps forward one snapshot, returning the restored `Arc<Project>` if available.
    pub fn redo(&mut self) -> Option<&Arc<Project>> {
        let entry = self.redo_stack.pop()?;
        let past = std::mem::replace(&mut self.current, entry.project);
        let past_rev = self.current_revision;
        self.current_revision = entry.revision;
        self.undo_stack.push_back(HistoryEntry {
            project: past,
            revision: past_rev,
            label: entry.label,
        });
        while self.undo_stack.len() > self.max_depth {
            self.undo_stack.pop_front();
        }
        Some(&self.current)
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    pub fn undo_label(&self) -> Option<&str> {
        self.undo_stack.back().map(|e| e.label.as_str())
    }

    pub fn redo_label(&self) -> Option<&str> {
        self.redo_stack.last().map(|e| e.label.as_str())
    }

    /// Returns `true` when the current revision differs from the last saved revision.
    pub fn is_dirty(&self) -> bool {
        self.current_revision != self.saved_revision
    }

    /// Marks the current snapshot as persisted to disk.
    pub fn mark_saved(&mut self) {
        self.saved_revision = self.current_revision;
    }

    /// Begins an isolated [`DraftSession`] cloned from the current snapshot.
    /// Dropping the session without calling [`ProjectHistory::commit_draft`] leaves history intact.
    pub fn begin_draft(&self, label: impl Into<String>) -> DraftSession {
        DraftSession {
            base_revision: self.current_revision,
            draft: (*self.current).clone(),
            label: label.into(),
        }
    }

    /// Atomically commits a [`DraftSession`] as a single undo step.
    ///
    /// Returns `None` when the live revision moved after the draft was opened, so a
    /// concurrent edit is not overwritten.
    pub fn commit_draft(&mut self, session: DraftSession) -> Option<&Arc<Project>> {
        if session.base_revision != self.current_revision {
            return None;
        }
        Some(self.commit(session.draft, session.label))
    }
}
