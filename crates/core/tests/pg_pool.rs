//! The Postgres pool size is a deployment knob (`UNICRON_PG_MAX_CONNECTIONS`,
//! resolved by the server): `pg::connect` must pass it through to the pool
//! options rather than silently defaulting — core reads no environment.

#![cfg(feature = "postgres")]

mod pg_common;

use pg_common::ScratchDb;
use unicron_core::pg;

#[tokio::test]
async fn connect_passes_the_pool_size_through_to_the_pool_options() {
    let Some((db, bootstrap)) = ScratchDb::create("pool").await else {
        return;
    };

    // `pg::connect` is the only pool-construction path: the requested size
    // (the wiring hands in the knob's resolved value) must land in the pool
    // options.
    let pool = pg::connect(&db.url(), 7)
        .await
        .expect("connect to the scratch database");
    assert_eq!(pool.options().get_max_connections(), 7);

    bootstrap.close().await;
    db.dispose(pool).await;
}
