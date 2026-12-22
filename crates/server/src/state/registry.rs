//! The live session registry: the server's in-memory view of the sessions it
//! knows about (the persisted session store cannot carry the generating flag
//! or list closed sessions).

use std::collections::HashSet;
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, Utc};
use unicron_core::{SessionHandle, TicketId};

/// One linked session's live state (the in-memory session store cannot carry
/// the generating flag or list closed sessions, so the server keeps this).
#[derive(Debug, Clone)]
pub struct SessionEntry {
    pub session_id: String,
    pub ticket_id: TicketId,
    pub role: unicron_core::ActorRole,
    pub model: Option<String>,
    pub opened_at: DateTime<Utc>,
    /// The session is currently generating (OpenCode reported activity).
    pub active: bool,
    /// Persisted closed state (closed by a stop/finalization action).
    pub closed: bool,
    /// When the session was closed, when known.
    pub closed_at: Option<DateTime<Utc>>,
}

/// Live session registry (shared mutable state, mutex-guarded).
#[derive(Debug, Clone)]
pub struct SessionRegistry {
    entries: Arc<Mutex<Vec<SessionEntry>>>,
    /// Serializes snapshot/delete/closure-write phases across concurrent
    /// finalizers and role-step snapshots.
    pub finalization_lock: Arc<tokio::sync::Mutex<()>>,
    /// Successful remote DELETEs observed by this process.  This distinguishes
    /// them from failed DELETEs and keeps closure-write retries from deleting
    /// again or reporting closure too early.
    remote_closed: Arc<Mutex<HashSet<String>>>,
}

impl Default for SessionRegistry {
    fn default() -> Self {
        Self {
            entries: Arc::new(Mutex::new(Vec::new())),
            finalization_lock: Arc::new(tokio::sync::Mutex::new(())),
            remote_closed: Arc::new(Mutex::new(HashSet::new())),
        }
    }
}

/// Locks the registry's mutex, recovering the entries after a poison (design
/// D2): poisoning only happens after another panic already unwound through
/// the lock, and the entry list is small — recovering beats panicking a
/// request task.
fn lock(mutex: &Mutex<Vec<SessionEntry>>) -> std::sync::MutexGuard<'_, Vec<SessionEntry>> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn lock_set(mutex: &Mutex<HashSet<String>>) -> std::sync::MutexGuard<'_, HashSet<String>> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, handle: SessionHandle) {
        let mut entries = lock(&self.entries);
        if entries
            .iter()
            .any(|entry| entry.session_id == handle.session_id)
        {
            return;
        }
        entries.push(SessionEntry {
            session_id: handle.session_id,
            ticket_id: handle.ticket_id,
            role: handle.role,
            model: handle.model,
            opened_at: handle.opened_at,
            active: false,
            closed: false,
            closed_at: None,
        });
    }

    /// Update the generating flag; returns whether the state changed (so the
    /// relay only announces real transitions).
    pub fn set_generating(&self, session_id: &str, active: bool) -> bool {
        let mut entries = lock(&self.entries);
        let Some(entry) = entries.iter_mut().find(|e| e.session_id == session_id) else {
            return false;
        };
        if entry.active == active {
            return false;
        }
        entry.active = active;
        true
    }

    pub fn is_generating(&self, session_id: &str) -> bool {
        lock(&self.entries)
            .iter()
            .any(|e| e.session_id == session_id && e.active && !e.closed)
    }

    pub fn mark_closed(&self, session_id: &str) {
        if let Some(entry) = lock(&self.entries)
            .iter_mut()
            .find(|e| e.session_id == session_id)
        {
            entry.closed = true;
            entry.active = false;
            if entry.closed_at.is_none() {
                entry.closed_at = Some(Utc::now());
            }
        }
        lock_set(&self.remote_closed).remove(session_id);
    }

    pub fn mark_remote_closed(&self, session_id: &str) {
        lock_set(&self.remote_closed).insert(session_id.to_string());
    }

    pub fn remote_closed(&self, session_id: &str) -> bool {
        lock_set(&self.remote_closed).contains(session_id)
    }

    pub fn ticket_of(&self, session_id: &str) -> Option<TicketId> {
        lock(&self.entries)
            .iter()
            .find(|e| e.session_id == session_id)
            .map(|e| e.ticket_id)
    }

    pub fn list_for_ticket(&self, ticket_id: &TicketId) -> Vec<SessionEntry> {
        let entries = lock(&self.entries);
        let mut list: Vec<SessionEntry> = entries
            .iter()
            .filter(|e| &e.ticket_id == ticket_id)
            .cloned()
            .collect();
        list.sort_by_key(|entry| entry.opened_at);
        list
    }

    pub fn open_for_ticket(&self, ticket_id: &TicketId) -> Vec<SessionEntry> {
        self.list_for_ticket(ticket_id)
            .into_iter()
            .filter(|e| !e.closed)
            .collect()
    }
}
