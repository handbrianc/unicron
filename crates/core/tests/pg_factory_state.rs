//! The factory-state store against real Postgres (design D6): the active
//! project binding round-trips through the single `factory_state` row.
//! Scratch databases only.

#![cfg(feature = "postgres")]

mod pg_common;

use sqlx::Row;
use unicron_core::pg::{PgFactoryStateStore, run_migrations};
use unicron_core::ports::FactoryStateStore;

#[tokio::test]
async fn the_active_project_round_trips_through_the_single_row() {
    let Some((db, pool)) = pg_common::ScratchDb::create("factory_state").await else {
        return;
    };
    run_migrations(&pool)
        .await
        .expect("embedded migrations run in the scratch database");
    let store = PgFactoryStateStore::new(pool.clone());

    // Migration 0004 seeds the row unbound: a fresh factory starts with no
    // active project.
    assert_eq!(store.get_active().await.unwrap(), None);

    // Binding persists, and re-binding overwrites the previous value.
    store
        .set_active(Some("/projects/cookie-shop"))
        .await
        .unwrap();
    assert_eq!(
        store.get_active().await.unwrap().as_deref(),
        Some("/projects/cookie-shop")
    );
    store.set_active(Some("/projects/pet-shop")).await.unwrap();
    assert_eq!(
        store.get_active().await.unwrap().as_deref(),
        Some("/projects/pet-shop")
    );

    // The auto-approval setting defaults off, round-trips, and never
    // overwrites the active project binding (design D1).
    assert!(!store.get_auto_approve_proposals().await.unwrap());
    store.set_auto_approve_proposals(true).await.unwrap();
    assert!(store.get_auto_approve_proposals().await.unwrap());
    assert_eq!(
        store.get_active().await.unwrap().as_deref(),
        Some("/projects/pet-shop"),
        "changing the setting preserves the active project"
    );
    store.set_auto_approve_proposals(false).await.unwrap();
    assert!(!store.get_auto_approve_proposals().await.unwrap());

    // The terminal UI opt-out defaults off (terminal enabled by default),
    // round-trips, and preserves the active project binding.
    assert!(!store.get_terminal_opt_out().await.unwrap());
    store.set_terminal_opt_out(true).await.unwrap();
    assert!(store.get_terminal_opt_out().await.unwrap());
    assert_eq!(
        store.get_active().await.unwrap().as_deref(),
        Some("/projects/pet-shop"),
        "changing the terminal opt-out preserves the active project"
    );
    store.set_terminal_opt_out(false).await.unwrap();
    assert!(!store.get_terminal_opt_out().await.unwrap());
    assert!(
        !store.get_auto_approve_proposals().await.unwrap(),
        "changing the terminal opt-out preserves auto-approval"
    );

    // Clearing unbinds (`set_active(None)` keeps the port honest, design
    // D6) — and the upsert never grows the table beyond its one row.
    store.set_active(None).await.unwrap();
    assert_eq!(store.get_active().await.unwrap(), None);
    let rows = sqlx::query("SELECT COUNT(*) AS count FROM factory_state")
        .fetch_one(&pool)
        .await
        .expect("count factory_state rows")
        .get::<i64, _>("count");
    assert_eq!(rows, 1, "the table carries exactly one row");

    db.dispose(pool).await;
}
