//! Centralized clock so the domain has one place to get "now".

use chrono::{DateTime, Utc};

pub fn now() -> DateTime<Utc> {
    Utc::now()
}
