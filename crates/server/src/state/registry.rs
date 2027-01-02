//! The live session registry: the server's in-memory view of the sessions it
//! knows about (the persisted session store cannot carry the generating flag
//! or list closed sessions).

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};

use chrono::{DateTime, Utc};
use unicron_config::SessionScope;
use unicron_core::{SessionHandle, Status, TicketId};

/// Base retry delay for a repeated reconcile publish, doubled per attempt.
const RECONCILE_BASE_DELAY_SECONDS: u64 = 15;

/// Cap on the exponential base delay before deterministic jitter (6 hours).
const RECONCILE_MAX_DELAY_SECONDS: u64 = 21_600;

/// How long the first publish for an unchanged ticket/status keeps a
/// pending-queued marker. The queued trigger may still be waiting in the role
/// consumer behind other work; suppressing republishing for this TTL stops
/// reconcile from stacking duplicate queued triggers.
const RECONCILE_QUEUED_TRIGGER_TTL_SECONDS: u64 = 900;

/// Per-ticket/status reconcile publish backoff with deterministic jitter.
#[derive(Debug, Clone, Default)]
pub struct ReconcileThrottle {
    entries: Arc<Mutex<HashMap<(TicketId, Status), ThrottleEntry>>>,
}

#[derive(Debug, Clone)]
struct ThrottleEntry {
    ticket_updated_at: DateTime<Utc>,
    attempts: u32,
    next_attempt_at: DateTime<Utc>,
    /// Recorded on the first publish for an unchanged ticket/status: an
    /// unchanged ticket is not due again until both this and `next_attempt_at`
    /// pass. Later attempts keep the original deadline expired and follow
    /// ordinary exponential backoff.
    queued_until: DateTime<Utc>,
}

impl ReconcileThrottle {
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether the ticket/status pair may publish now. An interval at or below
    /// zero bypasses the backoff (the test harness's "no debounce" mode).
    pub fn is_due(
        &self,
        ticket_id: TicketId,
        status: Status,
        ticket_updated_at: DateTime<Utc>,
        now: DateTime<Utc>,
        interval: chrono::Duration,
    ) -> bool {
        if interval <= chrono::Duration::zero() {
            return true;
        }
        let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        match entries.get(&(ticket_id, status)) {
            Some(entry) if entry.ticket_updated_at == ticket_updated_at => {
                now >= entry.next_attempt_at && now >= entry.queued_until
            }
            _ => true,
        }
    }

    /// Record a publish for the ticket/status pair, scheduling the next
    /// attempt with exponential backoff plus deterministic jitter. The first
    /// publish for an unchanged ticket/status also records the pending-queued
    /// deadline; a changed `ticket_updated_at` or status resets the attempt
    /// count and both deadlines.
    pub fn record_publish(
        &self,
        ticket_id: TicketId,
        status: Status,
        ticket_updated_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (ticket_id, status);
        let previous = entries
            .get(&key)
            .filter(|entry| entry.ticket_updated_at == ticket_updated_at);
        let (attempts, queued_until) = match previous {
            Some(entry) => (
                entry.attempts.saturating_add(1),
                // Later attempts use ordinary exponential backoff; keep the
                // first publish's queued deadline instead of extending it.
                entry.queued_until,
            ),
            None => (
                1,
                now + chrono::Duration::seconds(RECONCILE_QUEUED_TRIGGER_TTL_SECONDS as i64),
            ),
        };
        // Keep only the ticket's latest status so a status change (including
        // returning to a prior status) starts a fresh schedule.
        entries.retain(|&(entry_ticket, entry_status), _| {
            entry_ticket != ticket_id || entry_status == status
        });
        let next_attempt_at = now + retry_delay(ticket_id, status, attempts);
        entries.insert(
            key,
            ThrottleEntry {
                ticket_updated_at,
                attempts,
                next_attempt_at,
                queued_until,
            },
        );
    }
}

/// Exponential base delay, capped at six hours, plus deterministic jitter
/// over `0..=base/2` derived from the ticket id, status, and attempt count.
fn retry_delay(ticket_id: TicketId, status: Status, attempts: u32) -> chrono::Duration {
    let exponent = attempts.saturating_sub(1).min(16);
    let base_seconds = RECONCILE_BASE_DELAY_SECONDS
        .saturating_mul(1u64 << exponent)
        .min(RECONCILE_MAX_DELAY_SECONDS);
    let base_ms = base_seconds * 1_000;
    let jitter_ms = deterministic_jitter_ms(ticket_id, status, attempts, base_ms / 2 + 1);
    chrono::Duration::milliseconds((base_ms + jitter_ms) as i64)
}

fn deterministic_jitter_ms(ticket_id: TicketId, status: Status, attempts: u32, modulo: u64) -> u64 {
    if modulo == 0 {
        return 0;
    }
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in ticket_id
        .as_bytes()
        .iter()
        .copied()
        .chain(std::iter::once(status as u8))
        .chain(attempts.to_le_bytes())
    {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash % modulo
}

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
    /// Chronological roles that drove this session (ticket-scoped history).
    pub role_history: Vec<unicron_core::ActorRole>,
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
    /// Tickets with server-side background work in progress (for example the
    /// post-Done lifecycle finalization) even when no linked agent session is
    /// currently generating.
    working_tickets: Arc<Mutex<HashSet<TicketId>>>,
    /// Reconcile republish backoff keyed by `(ticket_id, status)`.
    reconcile_throttle: ReconcileThrottle,
    /// Session reuse scope resolved from configuration (`ticket` default).
    session_scope: SessionScope,
}

impl Default for SessionRegistry {
    fn default() -> Self {
        Self {
            entries: Arc::new(Mutex::new(Vec::new())),
            finalization_lock: Arc::new(tokio::sync::Mutex::new(())),
            remote_closed: Arc::new(Mutex::new(HashSet::new())),
            working_tickets: Arc::new(Mutex::new(HashSet::new())),
            reconcile_throttle: ReconcileThrottle::default(),
            session_scope: SessionScope::Ticket,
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

fn lock_set<T>(mutex: &Mutex<HashSet<T>>) -> std::sync::MutexGuard<'_, HashSet<T>> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_scope(scope: SessionScope) -> Self {
        Self {
            session_scope: scope,
            ..Self::default()
        }
    }

    pub fn session_scope(&self) -> SessionScope {
        self.session_scope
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
            role_history: vec![handle.role],
        });
    }

    /// Updates the current role/model of a ticket-scoped session after an
    /// agent/model switch and appends the role to its history.
    pub fn update_role(
        &self,
        session_id: &str,
        role: unicron_core::ActorRole,
        model: Option<&str>,
    ) {
        let mut entries = lock(&self.entries);
        if let Some(entry) = entries.iter_mut().find(|e| e.session_id == session_id) {
            entry.role = role;
            entry.model = model.map(str::to_string);
            if entry.role_history.last() != Some(&role) {
                entry.role_history.push(role);
            }
        }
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

    /// Mark a ticket as having server-side work in progress; returns whether
    /// the flag changed (so callers only announce real transitions).
    pub fn set_ticket_working(&self, ticket_id: TicketId, active: bool) -> bool {
        let mut working = lock_set(&self.working_tickets);
        if active {
            working.insert(ticket_id)
        } else {
            working.remove(&ticket_id)
        }
    }

    /// Whether the ticket is currently marked as having server-side work in
    /// progress.
    pub fn is_ticket_working(&self, ticket_id: &TicketId) -> bool {
        lock_set(&self.working_tickets).contains(ticket_id)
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

    /// The registry-owned reconcile publish throttle.
    pub fn reconcile_throttle(&self) -> &ReconcileThrottle {
        &self.reconcile_throttle
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ticket_working_flag_tracks_background_work() {
        let registry = SessionRegistry::new();
        let ticket_id = TicketId::nil();
        assert!(!registry.is_ticket_working(&ticket_id));
        assert!(registry.set_ticket_working(ticket_id, true));
        assert!(!registry.set_ticket_working(ticket_id, true));
        assert!(registry.is_ticket_working(&ticket_id));
        assert!(registry.set_ticket_working(ticket_id, false));
        assert!(!registry.set_ticket_working(ticket_id, false));
        assert!(!registry.is_ticket_working(&ticket_id));
    }

    fn throttle_fixture() -> (
        ReconcileThrottle,
        TicketId,
        Status,
        DateTime<Utc>,
        DateTime<Utc>,
    ) {
        let throttle = ReconcileThrottle::new();
        let ticket_id = TicketId::nil();
        let status = Status::Idea;
        let now = DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let updated_at = now - chrono::Duration::seconds(60);
        (throttle, ticket_id, status, updated_at, now)
    }

    fn next_attempt_at(
        throttle: &ReconcileThrottle,
        ticket_id: TicketId,
        status: Status,
    ) -> (u32, DateTime<Utc>, DateTime<Utc>) {
        let entries = throttle.entries.lock().unwrap();
        let entry = entries.get(&(ticket_id, status)).expect("throttle entry");
        (entry.attempts, entry.next_attempt_at, entry.queued_until)
    }

    #[test]
    fn reconcile_throttle_first_call_is_due() {
        let (throttle, ticket_id, status, updated_at, now) = throttle_fixture();
        assert!(throttle.is_due(
            ticket_id,
            status,
            updated_at,
            now,
            chrono::Duration::seconds(5)
        ));
    }

    #[test]
    fn reconcile_throttle_waits_until_next_attempt_then_allows() {
        let (throttle, ticket_id, status, updated_at, now) = throttle_fixture();
        let interval = chrono::Duration::seconds(5);
        throttle.record_publish(ticket_id, status, updated_at, now);
        assert!(!throttle.is_due(ticket_id, status, updated_at, now, interval));
        let (attempts, next, queued_until) = next_attempt_at(&throttle, ticket_id, status);
        assert_eq!(attempts, 1);
        assert_eq!(
            queued_until,
            now + chrono::Duration::seconds(RECONCILE_QUEUED_TRIGGER_TTL_SECONDS as i64)
        );
        assert!(!throttle.is_due(
            ticket_id,
            status,
            updated_at,
            next - chrono::Duration::milliseconds(1),
            interval
        ));
        // The backoff deadline alone would allow a republish here, but the
        // pending-queued marker still suppresses it until its TTL passes.
        assert!(
            next < queued_until,
            "first backoff deadline precedes the queued TTL"
        );
        assert!(
            !throttle.is_due(ticket_id, status, updated_at, next, interval),
            "first queued marker suppresses while backoff alone is due"
        );
        assert!(!throttle.is_due(
            ticket_id,
            status,
            updated_at,
            queued_until - chrono::Duration::milliseconds(1),
            interval
        ));
        assert!(throttle.is_due(ticket_id, status, updated_at, queued_until, interval));

        // A later publish after the queued marker expired follows ordinary
        // exponential backoff without extending the first queued deadline.
        throttle.record_publish(ticket_id, status, updated_at, queued_until);
        let (attempts, next, queued_again) = next_attempt_at(&throttle, ticket_id, status);
        assert_eq!(attempts, 2);
        assert_eq!(
            queued_again, queued_until,
            "later attempts do not reset the queued marker"
        );
        assert!(!throttle.is_due(ticket_id, status, updated_at, queued_until, interval));
        assert!(!throttle.is_due(
            ticket_id,
            status,
            updated_at,
            next - chrono::Duration::milliseconds(1),
            interval
        ));
        assert!(throttle.is_due(ticket_id, status, updated_at, next, interval));
    }

    #[test]
    fn reconcile_throttle_resets_on_updated_at_or_status_change() {
        let (throttle, ticket_id, status, updated_at, now) = throttle_fixture();
        let interval = chrono::Duration::seconds(5);
        throttle.record_publish(ticket_id, status, updated_at, now);
        throttle.record_publish(ticket_id, status, updated_at, now);
        assert_eq!(next_attempt_at(&throttle, ticket_id, status).0, 2);
        assert!(!throttle.is_due(ticket_id, status, updated_at, now, interval));

        let new_updated_at = updated_at + chrono::Duration::seconds(1);
        assert!(throttle.is_due(ticket_id, status, new_updated_at, now, interval));
        throttle.record_publish(ticket_id, status, new_updated_at, now);
        let (attempts, _, queued_until) = next_attempt_at(&throttle, ticket_id, status);
        assert_eq!(attempts, 1);
        assert_eq!(
            queued_until,
            now + chrono::Duration::seconds(RECONCILE_QUEUED_TRIGGER_TTL_SECONDS as i64)
        );

        let new_status = Status::Proposed;
        assert!(!throttle.is_due(ticket_id, status, new_updated_at, now, interval));
        assert!(throttle.is_due(ticket_id, new_status, new_updated_at, now, interval));
        throttle.record_publish(ticket_id, new_status, new_updated_at, now);
        let (attempts, _, queued_until) = next_attempt_at(&throttle, ticket_id, new_status);
        assert_eq!(attempts, 1);
        assert_eq!(
            queued_until,
            now + chrono::Duration::seconds(RECONCILE_QUEUED_TRIGGER_TTL_SECONDS as i64)
        );
    }

    #[test]
    fn reconcile_throttle_queued_marker_resets_after_its_deadline() {
        let (throttle, ticket_id, status, updated_at, now) = throttle_fixture();
        let interval = chrono::Duration::seconds(5);
        throttle.record_publish(ticket_id, status, updated_at, now);
        let (_, _, first_queued_until) = next_attempt_at(&throttle, ticket_id, status);

        // A save before the first marker expires resets both the attempt count
        // and the queued deadline for the new ticket version.
        let saved_at = now + chrono::Duration::seconds(10);
        let new_updated_at = updated_at + chrono::Duration::seconds(11);
        assert!(throttle.is_due(ticket_id, status, new_updated_at, saved_at, interval));
        throttle.record_publish(ticket_id, status, new_updated_at, saved_at);
        let (attempts, _, queued_until) = next_attempt_at(&throttle, ticket_id, status);
        assert_eq!(attempts, 1);
        assert_eq!(
            queued_until,
            saved_at + chrono::Duration::seconds(RECONCILE_QUEUED_TRIGGER_TTL_SECONDS as i64)
        );
        assert!(
            queued_until > first_queued_until,
            "save resets the queued marker to a fresh TTL"
        );

        // A status change resets the queue marker too.
        let new_status = Status::Proposed;
        assert!(throttle.is_due(ticket_id, new_status, new_updated_at, saved_at, interval));
        throttle.record_publish(ticket_id, new_status, new_updated_at, saved_at);
        let (attempts, _, status_queued_until) = next_attempt_at(&throttle, ticket_id, new_status);
        assert_eq!(attempts, 1);
        assert_eq!(
            status_queued_until,
            saved_at + chrono::Duration::seconds(RECONCILE_QUEUED_TRIGGER_TTL_SECONDS as i64)
        );
    }

    #[test]
    fn reconcile_throttle_zero_interval_bypasses_but_records_state() {
        let (throttle, ticket_id, status, updated_at, now) = throttle_fixture();
        throttle.record_publish(ticket_id, status, updated_at, now);
        assert_eq!(next_attempt_at(&throttle, ticket_id, status).0, 1);
        assert!(throttle.is_due(ticket_id, status, updated_at, now, chrono::Duration::zero()));
        assert!(throttle.is_due(
            ticket_id,
            status,
            updated_at,
            now,
            chrono::Duration::milliseconds(-1)
        ));
        // Zero interval bypasses the checks but recording still advances the
        // backoff state.
        throttle.record_publish(ticket_id, status, updated_at, now);
        assert_eq!(next_attempt_at(&throttle, ticket_id, status).0, 2);
    }

    #[test]
    fn reconcile_throttle_backoff_is_exponential_capped_and_deterministic() {
        let (throttle, ticket_id, status, updated_at, now) = throttle_fixture();
        let mut previous_base = 0u64;
        for expected_attempt in 1..=14u32 {
            throttle.record_publish(ticket_id, status, updated_at, now);
            let (attempts, next, _) = next_attempt_at(&throttle, ticket_id, status);
            assert_eq!(attempts, expected_attempt);
            let delay_ms = (next - now).num_milliseconds();
            let base_seconds = 15u64
                .saturating_mul(1u64 << (expected_attempt - 1).min(16))
                .min(21_600);
            let base_ms = base_seconds * 1_000;
            assert!(
                delay_ms >= base_ms as i64,
                "attempt {attempts}: delay {delay_ms}ms below base {base_ms}ms"
            );
            assert!(
                delay_ms <= (base_ms + base_ms / 2) as i64,
                "attempt {attempts}: delay {delay_ms}ms exceeds jittered base {base_ms}ms"
            );
            if expected_attempt <= 11 {
                assert_eq!(base_seconds, 15 * (1 << (expected_attempt - 1)));
                assert!(base_seconds >= previous_base);
                previous_base = base_seconds;
            } else if expected_attempt >= 12 {
                assert_eq!(base_seconds, 21_600, "delay base is capped at six hours");
            }
        }
        assert_eq!(
            retry_delay(ticket_id, status, 1),
            retry_delay(ticket_id, status, 1)
        );
        let other = TicketId::from_u128(1);
        assert_ne!(
            retry_delay(ticket_id, status, 1),
            retry_delay(other, status, 1),
            "jitter should spread distinct tickets"
        );
        let jitter = retry_delay(ticket_id, status, 1) - chrono::Duration::seconds(15);
        assert!(jitter >= chrono::Duration::zero());
        assert!(jitter <= chrono::Duration::milliseconds(7_500));
    }
}
