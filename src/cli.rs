//! The CLI as a thin HTTP client of the running instance (design D3): the
//! server owns the board, so these commands only render it — one source of
//! truth, no second write path. Everything here is synchronous (`ureq`): a
//! one-shot CLI blocks on the answer, and `main` calls these directly from
//! its async entry (nothing else runs concurrently).

use anyhow::{Context, anyhow, bail};
use serde_json::Value;
use unicron_core::Status;

/// Longest title a row renders before clipping with `…` (one long title must
/// not flood the table).
const TITLE_LIMIT: usize = 60;

/// Response-body budget when surfacing a server refusal as an error.
const ERROR_BODY_LIMIT: usize = 200;

// --- instance URL -----------------------------------------------------------

/// The instance base URL: `http://<bind>` from the same `unicron.toml` +
/// `UNICRON_BIND` the server honors. Without a config file this reuses
/// `serve`'s fallback (`Config::fallback`: the directory is the factory
/// project, environment first, built-in default last), so the CLI looks
/// where a config-less server would actually be listening — the exact
/// precedence `serve` uses, not a second copy of it.
pub fn base_url() -> anyhow::Result<String> {
    let bind = match unicron_config::Config::load() {
        Ok(config) => config.bind_addr().to_string(),
        Err(unicron_config::ConfigError::NotFound { .. }) => {
            unicron_config::Config::fallback(&std::env::current_dir()?)?
                .bind_addr()
                .to_string()
        }
        Err(error) => return Err(error.into()),
    };
    Ok(instance_url(&bind))
}

/// The running instance's base URL from a resolved bind address: the
/// `http://` scheme is assembled in this one place (`base_url` and
/// `status`'s board section address the same plain-HTTP instance).
pub fn instance_url(bind: &str) -> String {
    format!("http://{bind}")
}

// --- commands ---------------------------------------------------------------

/// `unicron ticket create`: POSTs the ticket and prints the created summary
/// (`ticket <id> — <status>`, plus ` (change <id>)` when linked, plus
/// ` — blocked: <case_label>: <reason>` when blocked).
pub fn create_ticket(base: &str, title: &str, change: Option<&str>) -> anyhow::Result<()> {
    let body = match change {
        Some(change) => serde_json::json!({ "title": title, "change_id": change }),
        // A raw idea carries no change id; the field stays absent.
        None => serde_json::json!({ "title": title }),
    };
    let summary = request_json(
        ureq::post(&format!("{base}/api/tickets")).send_json(body),
        base,
    )?;
    println!("{}", format_created(&summary));
    Ok(())
}

/// `unicron project create`: POSTs the project and prints the created
/// summary (`project <name> — <path>`).
pub fn create_project(base: &str, name: &str) -> anyhow::Result<()> {
    let summary = request_json(
        ureq::post(&format!("{base}/api/projects")).send_json(serde_json::json!({ "name": name })),
        base,
    )?;
    println!(
        "project {} — {}",
        str_of(&summary["name"]),
        str_of(&summary["path"])
    );
    Ok(())
}

/// `unicron ticket list`: the board as aligned plain-text columns.
pub fn list_tickets(base: &str) -> anyhow::Result<()> {
    let board = request_json(ureq::get(&format!("{base}/api/board")).call(), base)?;
    println!("{}", format_ticket_rows(&board));
    Ok(())
}

/// The board section of `unicron status`: counts per column plus the blocked
/// tickets. The config summary printed before it is local data and must
/// survive a down server, so every failure here degrades to a printed hint
/// and `Ok` (design D3) instead of an error.
pub fn print_board_section(base: &str) -> anyhow::Result<()> {
    match ureq::get(&format!("{base}/api/board")).call() {
        Ok(response) => {
            // The config summary printed before this section is local data
            // and must survive a down server; a body the CLI cannot read or
            // render is the same kind of degradation (design D3) — a hint,
            // not a failure of `status`.
            let rendered = response
                .into_string()
                .ok()
                .and_then(|body| serde_json::from_str(&body).ok())
                .map(|board| format_board_section(&board));
            match rendered {
                Some(section) => println!("{section}"),
                None => println!(
                    "board: (the server's board data could not be read — run `unicron serve` for board data)"
                ),
            }
        }
        Err(ureq::Error::Status(code, _)) => println!(
            "board: (server not reachable [HTTP {code}] — run `unicron serve` for board data)"
        ),
        Err(ureq::Error::Transport(_)) => {
            println!("board: (server not reachable — run `unicron serve` for board data)");
        }
    }
    Ok(())
}

// --- HTTP plumbing ----------------------------------------------------------

/// Runs a request and parses its JSON body. A transport error means the
/// instance is not up (the message is the operator's next step); an HTTP
/// error status surfaces the server's own refusal body, truncated — it is
/// the API's contract for why the request was refused.
fn request_json(
    response: Result<ureq::Response, ureq::Error>,
    base: &str,
) -> anyhow::Result<Value> {
    match response {
        Ok(response) => {
            let body = response
                .into_string()
                .context("failed to read the server response")?;
            serde_json::from_str(&body).with_context(|| {
                format!(
                    "the server returned invalid JSON: {}",
                    truncate(&body, ERROR_BODY_LIMIT)
                )
            })
        }
        Err(ureq::Error::Status(code, response)) => {
            let body = response.into_string().unwrap_or_default();
            bail!(
                "server returned HTTP {code}: {}",
                truncate(&body, ERROR_BODY_LIMIT)
            )
        }
        Err(ureq::Error::Transport(_)) => Err(not_running(base)),
    }
}

/// The instance-down error (design D3): the message names the address and
/// the command that would put a server there, not a connection trace.
fn not_running(base: &str) -> anyhow::Error {
    anyhow!("cannot reach the unicron server at {base} — run `unicron serve` first")
}

// --- pure renderers ---------------------------------------------------------
//
// The JSON parsing and row formatting live in these `Value`-in/`String`-out
// functions so they are testable without a server (and asserted against real
// server payloads by the round-trip test below).

/// The created-ticket summary line: `ticket <id> — <status>`, plus
/// ` (change <id>)` when linked, plus ` — blocked: <case_label>: <reason>`
/// when blocked.
fn format_created(summary: &Value) -> String {
    let mut line = format!(
        "ticket {} — {}",
        str_of(&summary["id"]),
        str_of(&summary["status"]),
    );
    if let Some(change) = summary["change_id"].as_str() {
        line.push_str(&format!(" (change {change})"));
    }
    if let Some(blocked) = summary["blocked"].as_object() {
        line.push_str(&format!(
            " — blocked: {}: {}",
            str_of(&blocked["case_label"]),
            str_of(&blocked["reason"]),
        ));
    }
    line
}

/// The board as aligned columns: id, status, title, change, and the blocked
/// reason (the case label when the escalation carried no reason; empty when
/// the ticket is not blocked). An empty board renders as `no tickets`.
fn format_ticket_rows(board: &Value) -> String {
    let Some(tickets) = board["tickets"].as_array().filter(|t| !t.is_empty()) else {
        return "no tickets".to_string();
    };
    let header = ["ID", "STATUS", "TITLE", "CHANGE", "BLOCKED"];
    let mut rows: Vec<[String; 5]> = vec![header.map(String::from)];
    rows.extend(tickets.iter().map(ticket_row));
    render_table(&rows)
}

/// One table row for a ticket summary.
fn ticket_row(ticket: &Value) -> [String; 5] {
    let blocked = match ticket["blocked"].as_object() {
        Some(_) => {
            // The escalation always carries a case label; the reason is what
            // the human needs, so it wins the cell when present.
            let reason = str_of(&ticket["blocked"]["reason"]);
            if reason.is_empty() {
                str_of(&ticket["blocked"]["case_label"]).to_string()
            } else {
                reason.to_string()
            }
        }
        None => String::new(),
    };
    [
        str_of(&ticket["id"]).to_string(),
        str_of(&ticket["status"]).to_string(),
        truncate(str_of(&ticket["title"]), TITLE_LIMIT),
        str_of(&ticket["change_id"]).to_string(),
        blocked,
    ]
}

/// Fixed-width rendering: every column is as wide as its widest cell (header
/// included), cells separated by two spaces, trailing padding trimmed.
fn render_table(rows: &[[String; 5]]) -> String {
    let mut widths = [0usize; 5];
    for row in rows {
        for (cell, width) in row.iter().zip(&mut widths) {
            *width = (*width).max(cell.chars().count());
        }
    }
    rows.iter()
        .map(|row| {
            let mut line = String::new();
            for (cell, width) in row.iter().zip(widths) {
                line.push_str(&format!("{cell:<width$}  "));
            }
            line.trim_end().to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The board section of `status`: counts per column in `Status::ALL` (board)
/// order, then the blocked tickets with their escalation case + reason;
/// `board: no tickets` when the board has none.
fn format_board_section(board: &Value) -> String {
    let Some(tickets) = board["tickets"].as_array().filter(|t| !t.is_empty()) else {
        return "board: no tickets".to_string();
    };

    let counts = board_counts(tickets);
    let columns: Vec<String> = Status::ALL
        .iter()
        .zip(counts)
        .map(|(status, count)| format!("{status}: {count}"))
        .collect();
    let mut section = String::from("board:\n  ");
    section.push_str(&columns.join("  "));

    let blocked: Vec<(&str, &str, &str, &str)> = tickets
        .iter()
        .filter_map(|ticket| {
            ticket["blocked"].as_object()?;
            Some((
                str_of(&ticket["id"]),
                str_of(&ticket["title"]),
                str_of(&ticket["blocked"]["case_label"]),
                str_of(&ticket["blocked"]["reason"]),
            ))
        })
        .collect();
    if !blocked.is_empty() {
        section.push_str("\n  blocked tickets:");
        for (id, title, case_label, reason) in blocked {
            section.push_str(&format!("\n    {id} {title} — {case_label}: {reason}"));
        }
    }
    section
}

/// Tickets per column, in `Status::ALL` order. The board JSON carries status
/// slugs, which `Display` round-trips; unknown slugs count nowhere (the
/// server only emits the known pipeline statuses).
fn board_counts(tickets: &[Value]) -> [usize; Status::ALL.len()] {
    let mut counts = [0; Status::ALL.len()];
    for ticket in tickets {
        let slug = str_of(&ticket["status"]);
        if let Some(index) = Status::ALL
            .iter()
            .position(|status| status.to_string() == slug)
        {
            counts[index] += 1;
        }
    }
    counts
}

/// A JSON value as a string, or `""` when it is not one — the renderers
/// treat missing data as an empty cell, never a panic (indexing a `Value`
/// with a missing key yields `Null`, so chained lookups stay total).
fn str_of(value: &Value) -> &str {
    value.as_str().unwrap_or_default()
}

/// Clips to `limit` characters (char-boundary safe), marking the cut with
/// `…`.
fn truncate(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_string();
    }
    let mut clipped: String = text.chars().take(limit.saturating_sub(1)).collect();
    clipped.push('…');
    clipped
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // --- pure renderers -----------------------------------------------------

    #[test]
    fn created_summary_renders_change_and_blocked() {
        assert_eq!(
            format_created(&json!({"id": "t-1", "status": "idea"})),
            "ticket t-1 — idea"
        );
        assert_eq!(
            format_created(&json!({"id": "t-2", "status": "proposed", "change_id": "add-x"})),
            "ticket t-2 — proposed (change add-x)"
        );
        assert_eq!(
            format_created(&json!({
                "id": "t-3",
                "status": "blocked",
                "blocked": {"case": "failing_tests", "case_label": "failing tests", "reason": "suite red on main"},
            })),
            "ticket t-3 — blocked — blocked: failing tests: suite red on main"
        );
    }

    #[test]
    fn ticket_table_aligns_columns_clips_titles_and_falls_back_to_case_label() {
        let long_id = "a-very-long-identifier-000000000000000000000000000000000000000000000000";
        let long_title = "x".repeat(70);
        let board = json!({"tickets": [
            {"id": long_id, "status": "idea", "title": "short", "change_id": null, "blocked": null},
            {"id": "t-2", "status": "blocked", "title": long_title, "change_id": "add-x",
             "blocked": {"case": "failing_tests", "case_label": "failing tests", "reason": ""}},
        ]});
        let text = format_ticket_rows(&board);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");

        // Header first; every column starts at the same offset on every line
        // (the id column is as wide as the long id, so the status cell of the
        // short row is padded over).
        let status_at = lines[0].find("STATUS").expect("STATUS header");
        assert_eq!(&lines[1][status_at..status_at + 4], "idea");
        assert_eq!(&lines[2][status_at..status_at + 7], "blocked");

        // The long title is clipped with `…`, never the full 70 x's.
        assert!(text.contains('…'), "{text}");
        assert!(!text.contains(&long_title), "{text}");

        // The escalation carries no reason, so the cell falls back to the
        // case label.
        assert!(text.contains("failing tests"), "{text}");

        // No trailing whitespace on the trimmed header line.
        assert_eq!(lines[0].trim_end(), lines[0], "{text}");
    }

    #[test]
    fn ticket_table_says_no_tickets_when_empty() {
        assert_eq!(format_ticket_rows(&json!({"tickets": []})), "no tickets");
    }

    #[test]
    fn board_section_counts_columns_in_pipeline_order_and_lists_blocked() {
        let board = json!({"tickets": [
            {"id": "t-1", "title": "raw idea", "status": "idea", "blocked": null},
            {"id": "t-2", "title": "stuck", "status": "blocked",
             "blocked": {"case": "failing_tests", "case_label": "failing tests", "reason": "suite red on main"}},
            {"id": "t-3", "title": "shipped", "status": "done", "blocked": null},
        ]});
        let section = format_board_section(&board);
        assert!(
            section.contains(
                "board:\n  idea: 1  ux_researcher: 0  product_designer: 0  \
                 proposed: 0  ready: 0  implementing: 0  frontend_engineer: 0  \
                 data_engineer: 0  ai_ml_engineer: 0  platform_engineer: 0  \
                 security_engineer: 0  technical_writer: 0  verifying: 0  \
                 devops_release_engineer: 0  site_reliability_engineer: 0  \
                 support_engineer: 0  privacy_compliance_engineer: 0  \
                 done: 1  blocked: 1"
            ),
            "{section}"
        );
        assert!(
            section
                .contains("\n  blocked tickets:\n    t-2 stuck — failing tests: suite red on main"),
            "{section}"
        );
    }

    #[test]
    fn board_section_says_no_tickets_when_empty() {
        assert_eq!(
            format_board_section(&json!({"tickets": []})),
            "board: no tickets"
        );
    }

    // --- round trip ---------------------------------------------------------

    /// Fetches the board over real HTTP (ureq blocks, so off the runtime).
    async fn get_board(base: &str) -> Value {
        let base = base.to_string();
        let body = tokio::task::spawn_blocking(move || {
            ureq::get(&format!("{base}/api/board"))
                .call()
                .expect("board request")
                .into_string()
                .expect("board body")
        })
        .await
        .expect("join");
        serde_json::from_str(&body).expect("board json")
    }

    #[tokio::test]
    async fn round_trip_create_list_and_board_against_the_in_process_server() {
        // The proven crates/server/tests/api.rs wiring: in-memory ports around
        // a temp factory project (the linked change's proposal lives on disk),
        // served on an ephemeral loopback port.
        let dir = tempfile::tempdir().expect("temp project");
        let change_dir = dir.path().join("openspec/changes/add-dashboard");
        std::fs::create_dir_all(&change_dir).expect("change dir");
        std::fs::write(change_dir.join("proposal.md"), "# Proposal\n\nbody\n").expect("proposal");

        // Seed the project bootstrap markers: this round-trip test runs
        // against the in-memory services without host openspec/codegraph
        // tooling or a live OpenCode server.
        std::fs::create_dir_all(dir.path().join(".git")).expect("git marker");
        std::fs::create_dir_all(dir.path().join(".codegraph")).expect("codegraph marker");
        std::fs::write(dir.path().join("openspec/config.yaml"), "config\n")
            .expect("openspec config");
        std::fs::write(
            dir.path().join("opencode.jsonc"),
            r#"{"plugins":["oh-my-opencode-slim"],"mcp":{"codegraph":{"type":"local","command":["codegraph","serve","--mcp"],"enabled":true}}}"#,
        )
        .expect("opencode config");
        std::fs::write(
            dir.path().join("AGENTS.md"),
            "# Project Agents\n\n<!-- CODEGRAPH_START -->\n## CodeGraph\n<!-- CODEGRAPH_END -->\n",
        )
        .expect("agents");

        let config = unicron_config::Config {
            project: unicron_config::ProjectConfig {
                path: Some(dir.path().to_path_buf()),
            },
            ..unicron_config::Config::default()
        };
        let router = unicron_server::serve::build_router(
            unicron_server::state::AppServices::in_memory(&config, None)
                .expect("in-memory services"),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
        let server = tokio::spawn(async move {
            axum::serve(listener, router.into_make_service())
                .await
                .expect("server")
        });

        // ureq blocks, so the CLI helpers run off the runtime's workers.
        tokio::task::spawn_blocking({
            let base = base.clone();
            move || create_ticket(&base, "add dashboard", Some("add-dashboard"))
        })
        .await
        .expect("join")
        .expect("create");

        // The created ticket is on the board (its proposal is on disk, so it
        // starts `proposed`), and the summary line the command prints carries
        // the new id.
        let board = get_board(&base).await;
        let tickets = board["tickets"].as_array().expect("tickets");
        assert_eq!(tickets.len(), 1, "{board}");
        assert_eq!(tickets[0]["status"], "proposed", "{board}");
        let id = tickets[0]["id"].as_str().expect("id").to_string();
        let line = format_created(&tickets[0]);
        assert!(line.contains(&id), "{line}");
        assert!(line.contains("proposed"), "{line}");
        assert!(line.contains("(change add-dashboard)"), "{line}");

        // `ticket list` renders the ticket as a row.
        let table = format_ticket_rows(&board);
        assert!(table.contains(&id), "{table}");
        assert!(table.contains("add dashboard"), "{table}");

        // Escalate it over the API; the status section counts the blocked
        // column and lists the escalation reason.
        tokio::task::spawn_blocking({
            let base = base.clone();
            let id = id.clone();
            move || -> anyhow::Result<()> {
                ureq::post(&format!("{base}/api/tickets/{id}/escalate")).send_json(json!({
                    "case": "failing_tests",
                    "reason": "suite red on main",
                }))?;
                Ok(())
            }
        })
        .await
        .expect("join")
        .expect("escalate");

        let board = get_board(&base).await;
        let section = format_board_section(&board);
        assert!(
            section.contains(
                "board:\n  idea: 0  ux_researcher: 0  product_designer: 0  \
                 proposed: 0  ready: 0  implementing: 0  frontend_engineer: 0  \
                 data_engineer: 0  ai_ml_engineer: 0  platform_engineer: 0  \
                 security_engineer: 0  technical_writer: 0  verifying: 0  \
                 devops_release_engineer: 0  site_reliability_engineer: 0  \
                 support_engineer: 0  privacy_compliance_engineer: 0  \
                 done: 0  blocked: 1"
            ),
            "{section}"
        );
        assert!(
            section.contains(&format!(
                "\n    {id} add dashboard — failing tests: suite red on main"
            )),
            "{section}"
        );

        // The command paths themselves run against the live instance…
        tokio::task::spawn_blocking({
            let base = base.clone();
            move || list_tickets(&base)
        })
        .await
        .expect("join")
        .expect("list");
        tokio::task::spawn_blocking({
            let base = base.clone();
            move || print_board_section(&base)
        })
        .await
        .expect("join")
        .expect("board section");

        // …and degrade gracefully when it is down (nothing listens there).
        tokio::task::spawn_blocking(|| print_board_section("http://127.0.0.1:1"))
            .await
            .expect("join")
            .expect("board section survives a down server");

        server.abort();
    }
}
