//! The board island: the one interactive island on the page.
//!
//! SSR-first: the island is fully server-rendered (columns, cards, drill-down
//! on demand), so the board stays readable if hydration fails; after
//! hydration the island subscribes to `/api/events` (SSE) and refetches board
//! and transcript data as events arrive.

use leptos::prelude::*;
use leptos::task::spawn_local;
use std::future::Future;

use crate::dto::{
    BoardData, COLUMNS, SuiteResultDto, TestResultsDto, TicketDetail, TicketSummary, TranscriptData,
};

/// The board: columns left to right, one card per ticket.
#[island]
pub fn BoardIsland(initial: BoardData) -> impl IntoView {
    let board = RwSignal::new(initial);
    let detail = RwSignal::new(None::<TicketDetail>);
    let transcript_session = RwSignal::new(None::<String>);
    let transcript = RwSignal::new(None::<TranscriptData>);
    let message = RwSignal::new(None::<String>);
    let new_title = RwSignal::new(String::new());
    let new_change = RwSignal::new(String::new());

    // --- live updates (client only; a no-op while rendering on the server) ---
    connect_events(board, transcript_session, transcript);

    // --- layout -------------------------------------------------------------
    view! {
        <div class="board-wrap">
            <div class="board-toolbar">
                <input
                    class="input"
                    placeholder="Ticket title"
                    data-testid="create-title"
                    bind:value=new_title
                />
                <input
                    class="input"
                    placeholder="OpenSpec change id (optional)"
                    data-testid="create-change-id"
                    bind:value=new_change
                />
                <button class="button primary" on:click=move |_| create_ticket_action(
                    new_title,
                    new_change,
                    board,
                    message,
                )>"Create ticket"</button>
            </div>

            {move || {
                message.get().map(|text| view! { <p class="error-line">{text}</p> })
            }}

            <div class="board">
                {move || {
                    let data = board.get();
                    COLUMNS
                        .iter()
                        .map(|column| {
                            let tickets: Vec<TicketSummary> = data
                                .tickets
                                .iter()
                                .filter(|ticket| ticket.status == *column)
                                .cloned()
                                .collect();
                            let count = tickets.len();
                            let empty = tickets.is_empty();
                            view! {
                                <div class="column" data-column=*column>
                                    <h2 class="column-title">
                                        {column_label(column)}
                                        <span class="count">{count}</span>
                                    </h2>
                                    <div class="cards">
                                        {tickets
                                            .into_iter()
                                            .map(|ticket| {
                                                card_view(ticket, board, detail, message)
                                            })
                                            .collect::<Vec<_>>()}
                                        {empty.then(|| view! { <p class="empty-column">"—"</p> })}
                                    </div>
                                </div>
                            }
                        })
                        .collect::<Vec<_>>()
                }}
            </div>

            {move || {
                (board.get().tickets.is_empty()).then(|| {
                    view! {
                        <p class="empty-hint">
                            "No tickets yet. Create the first ticket from an OpenSpec change \
                             (its proposal starts it in proposed) or as a raw idea."
                        </p>
                    }
                })
            }}

            {move || {
                detail.get().map(|data| {
                    detail_view(data, board, detail, message, transcript_session, transcript)
                })
            }}

            {move || {
                transcript_session.get().map(|session_id| {
                    transcript_view(transcript.get(), session_id, transcript_session, transcript)
                })
            }}
        </div>
    }
}

// --- actions ------------------------------------------------------------------

/// Runs one ticket mutation and updates the UI around it: on success the
/// error line clears, the board refetches, and an open drill-down refreshes
/// for `id`; on failure the error line shows the message. `fut` is built by
/// the caller — each action keeps its own server-function call (design D6).
fn run_action<T>(
    id: String,
    fut: impl Future<Output = Result<T, crate::dto::MutationError>> + 'static,
    board: RwSignal<BoardData>,
    detail: RwSignal<Option<TicketDetail>>,
    message: RwSignal<Option<String>>,
) {
    spawn_local(async move {
        match fut.await {
            Ok(_) => {
                message.set(None);
                refetch_board(board);
                refresh_detail(detail, id).await;
            }
            Err(error) => message.set(Some(error.to_string())),
        }
    });
}

fn create_ticket_action(
    new_title: RwSignal<String>,
    new_change: RwSignal<String>,
    board: RwSignal<BoardData>,
    message: RwSignal<Option<String>>,
) {
    spawn_local(async move {
        let title = new_title.get_untracked();
        let change = new_change.get_untracked();
        let change_id = if change.trim().is_empty() {
            None
        } else {
            Some(change)
        };
        match crate::app::fns::create_ticket(title, change_id).await {
            Ok(_) => {
                new_title.set(String::new());
                new_change.set(String::new());
                message.set(None);
                refetch_board(board);
            }
            Err(error) => message.set(Some(error.to_string())),
        }
    });
}

fn open_detail_action(
    id: String,
    detail: RwSignal<Option<TicketDetail>>,
    message: RwSignal<Option<String>>,
) {
    spawn_local(async move {
        match crate::app::fns::get_ticket_detail(id).await {
            Ok(data) => detail.set(Some(data)),
            Err(error) => message.set(Some(error.to_string())),
        }
    });
}

fn open_transcript_action(
    ticket_id: String,
    session_id: String,
    transcript_session: RwSignal<Option<String>>,
    transcript: RwSignal<Option<TranscriptData>>,
) {
    transcript_session.set(Some(session_id.clone()));
    transcript.set(None);
    spawn_local(async move {
        match crate::app::fns::get_transcript(ticket_id, session_id.clone()).await {
            Ok(data) => transcript.set(Some(data)),
            // The pane shows the failure instead of "Loading transcript…"
            // forever: TranscriptData.error exists for exactly this (D6).
            Err(error) => transcript.set(Some(TranscriptData {
                session_id,
                messages: Vec::new(),
                generating: false,
                error: Some(error.to_string()),
            })),
        }
    });
}

// --- refetch helpers ------------------------------------------------------------

/// Subscribe to the board's SSE stream. Client-only: the `hydrate` feature
/// implies wasm; the SSR build compiles this to a no-op (Effect::new's body
/// would never run on the server anyway, but the web-sys types do not exist
/// there).
#[cfg(feature = "hydrate")]
fn connect_events(
    board: RwSignal<BoardData>,
    transcript_session: RwSignal<Option<String>>,
    transcript: RwSignal<Option<TranscriptData>>,
) {
    use wasm_bindgen::prelude::*;

    use crate::dto::BoardEvent;

    Effect::new(move |_| {
        let Ok(source) = web_sys::EventSource::new(crate::EVENTS_PATH) else {
            return;
        };
        // Events published before (or during) hydration are not replayed by
        // the stream, so every (re)connect starts with a board refetch — the
        // page then converges on the server's state whatever it missed.
        let on_open = Closure::<dyn FnMut()>::new(move || {
            refetch_board(board);
        });
        source.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        // Page-lifetime callback: the browser owns it, so the Rust side must
        // not drop it while it can still be invoked.
        on_open.forget();
        let handler = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(
            move |event: web_sys::MessageEvent| {
                let Some(data) = event.data().as_string() else {
                    return;
                };
                let Ok(parsed) = serde_json::from_str::<BoardEvent>(&data) else {
                    return;
                };
                match parsed {
                    BoardEvent::TranscriptUpdated {
                        ticket_id,
                        session_id,
                    } => {
                        if transcript_session.get_untracked().as_deref()
                            == Some(session_id.as_str())
                        {
                            refetch_transcript(&ticket_id, &session_id, transcript);
                        }
                    }
                    // Every other event (including Refresh) is a board refetch hint.
                    _ => refetch_board(board),
                }
            },
        );
        source.set_onmessage(Some(handler.as_ref().unchecked_ref()));
        // Page-lifetime callback: the EventSource owns it from the JS side, so
        // the Rust side must not drop it while it can still be invoked.
        handler.forget();
        on_cleanup(move || {
            source.close();
        });
    });
}

#[cfg(not(feature = "hydrate"))]
fn connect_events(
    _board: RwSignal<BoardData>,
    _transcript_session: RwSignal<Option<String>>,
    _transcript: RwSignal<Option<TranscriptData>>,
) {
}

fn refetch_board(board: RwSignal<BoardData>) {
    spawn_local(async move {
        match crate::app::fns::get_board().await {
            Ok(data) => board.set(data),
            Err(error) => tracing::warn!("board refetch failed: {error}"),
        }
    });
}

#[cfg_attr(not(feature = "hydrate"), allow(dead_code))]
fn refetch_transcript(
    ticket_id: &str,
    session_id: &str,
    transcript: RwSignal<Option<TranscriptData>>,
) {
    let ticket_id = ticket_id.to_string();
    let session_id = session_id.to_string();
    spawn_local(async move {
        match crate::app::fns::get_transcript(ticket_id, session_id).await {
            Ok(data) => transcript.set(Some(data)),
            Err(error) => tracing::warn!("transcript refetch failed: {error}"),
        }
    });
}

async fn refresh_detail(detail: RwSignal<Option<TicketDetail>>, id: String) {
    // Only refresh a pane the user actually has open: card-level actions
    // (advance, resume, stop) must not pop the drill-down open over the
    // board — the card itself already reflects the new state.
    if detail.get_untracked().is_none() {
        return;
    }
    match crate::app::fns::get_ticket_detail(id).await {
        Ok(data) => detail.set(Some(data)),
        // Gone (or anything else): close the panel; the board shows the state.
        Err(_) => detail.set(None),
    }
}

// --- view pieces ----------------------------------------------------------------

fn column_label(column: &str) -> String {
    let mut chars = column.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// The next pipeline column after `status`, if the ticket can still flow.
fn next_column(status: &str) -> Option<&'static str> {
    let index = COLUMNS.iter().position(|column| *column == status)?;
    COLUMNS.get(index + 1).copied()
}

fn card_view(
    ticket: TicketSummary,
    board: RwSignal<BoardData>,
    detail: RwSignal<Option<TicketDetail>>,
    message: RwSignal<Option<String>>,
) -> impl IntoView {
    let tid = ticket.id.clone();
    let blocked = ticket.blocked.clone();
    let next = next_column(&ticket.status);

    // Blocked cards carry resume/stop actions (the spec's human escape hatch).
    let blocked_view = blocked.map({
        let tid = tid.clone();
        move |blocked| {
            let resume_id = tid.clone();
            let stop_id = tid.clone();
            view! {
                <div class="blocked-line">
                    <strong>{blocked.case_label.clone()}</strong>
                    " — "{blocked.reason.clone()}
                </div>
                <div class="card-actions">
                    <button
                        class="button"
                        on:click=move |event| {
                            event.stop_propagation();
                            run_action(
                                resume_id.clone(),
                                crate::app::fns::resume_ticket(resume_id.clone()),
                                board,
                                detail,
                                message,
                            );
                        }
                    >
                        "Resume"
                    </button>
                    <button
                        class="button"
                        on:click=move |event| {
                            event.stop_propagation();
                            run_action(
                                stop_id.clone(),
                                crate::app::fns::stop_sessions(stop_id.clone()),
                                board,
                                detail,
                                message,
                            );
                        }
                    >
                        "Stop"
                    </button>
                </div>
            }
        }
    });

    // Flowing cards offer the next pipeline step.
    let next_view = next.map({
        let tid = tid.clone();
        move |to| {
            view! {
                <button
                    class="button advance"
                    title=format!("Advance to {to}")
                    on:click=move |event| {
                        event.stop_propagation();
                        run_action(
                            tid.clone(),
                            crate::app::fns::advance_ticket(tid.clone(), to.to_string()),
                            board,
                            detail,
                            message,
                        );
                    }
                >
                    {format!("→ {to}")}
                </button>
            }
        }
    });

    view! {
        <div
            class=format!("card {}", if ticket.status == "blocked" { "card-blocked" } else { "" })
            data-ticket-id=ticket.id.clone()
            on:click=move |_| open_detail_action(tid.clone(), detail, message)
        >
            <div class="card-title">{ticket.title.clone()}</div>
            <div class="card-meta">
                {ticket
                    .change_id
                    .clone()
                    .map(|change| view! { <span class="chip">{change}</span> })}
                {(!ticket.has_proposal && ticket.change_id.is_some())
                    .then(|| view! { <span class="chip warn">"no proposal"</span> })}
                {ticket
                    .active
                    .then(|| view! { <span class="dot active" title="agent generating"></span> })}
                {ticket
                    .dashboard_facing
                    .then(|| view! { <span class="chip">"dashboard"</span> })}
            </div>
            {blocked_view}
            {next_view}
        </div>
    }
}

/// One recorded suite in the "Test results" section: the suite label, the
/// pass/fail verdict (the cards' chip vocabulary; `chip warn` marks the
/// failing case), the summary, and the muted output reference when recorded.
fn suite_row(label: &'static str, suite: SuiteResultDto) -> impl IntoView {
    let (verdict_class, verdict) = if suite.passed {
        ("chip", "pass")
    } else {
        ("chip warn", "fail")
    };
    view! {
        <li>
            <span class="chip">{label}</span>
            " "
            <span class=verdict_class>{verdict}</span>
            " "
            <span>{suite.summary}</span>
            {suite
                .output_ref
                .map(|output| view! { <span class="muted">" — "{output}</span> })}
        </li>
    }
}

/// The "Test results" section of the drill-down (record-test-results): what
/// the verifier recorded and the Definition-of-done gate consumed. Rendered
/// only once results exist, one row per recorded suite. The rows reuse the
/// drill-down's row-list styling (`ul.sessions`) but carry no `.session`
/// class, so session-scoped styling and selectors keep matching session rows
/// only.
fn test_results_view(results: TestResultsDto) -> impl IntoView {
    let TestResultsDto {
        unit,
        integration,
        e2e,
    } = results;
    let rows: Vec<_> = [("unit", unit), ("integration", integration), ("e2e", e2e)]
        .into_iter()
        .filter_map(|(label, suite)| suite.map(|suite| suite_row(label, suite)))
        .collect();
    let no_rows = rows.is_empty();
    view! {
        <section class="detail-section">
            <h3>"Test results"</h3>
            <ul class="sessions">
                {rows}
            </ul>
            {no_rows.then(|| view! { <p class="muted">"No suite results recorded."</p> })}
        </section>
    }
}

fn detail_view(
    data: TicketDetail,
    board: RwSignal<BoardData>,
    detail: RwSignal<Option<TicketDetail>>,
    message: RwSignal<Option<String>>,
    transcript_session: RwSignal<Option<String>>,
    transcript: RwSignal<Option<TranscriptData>>,
) -> impl IntoView {
    let resume_id = data.id.clone();
    let stop_id = data.id.clone();
    let approve_id = data.id.clone();
    // The detail's id is the ticket's — the session-open action targets the
    // ticket (the server picks the role).
    let ticket_id = data.id.clone();
    let deep_link_label = if data.openchamber.is_some() {
        "OpenChamber"
    } else {
        "OpenCode"
    };
    // A browser opens these on the dashboard viewer's machine: the
    // unspecified address (`0.0.0.0`, `::`) is a bind wildcard — how a
    // container listens on every interface — not a destination a browser
    // can dial. Loopback is where deployments publish the port. The config
    // normalizes ports at load, so only the ported forms appear here.
    let deep_link_base = data.openchamber.clone().unwrap_or_else(|| {
        data.opencode_base
            .replace("://0.0.0.0:", "://127.0.0.1:")
            .replace("://[::]:", "://[::1]:")
    });
    let factory_rule = format!("file://{}/openspec/config.yaml", data.project);

    view! {
        <div class="detail">
            <div class="detail-head">
                <h2 class="detail-title">{data.title.clone()}</h2>
                <span class="chip">{data.status.clone()}</span>
                <button
                    class="button close"
                    title="Close"
                    on:click=move |_| {
                        detail.set(None);
                        transcript_session.set(None);
                        transcript.set(None);
                    }
                >
                    "×"
                </button>
            </div>

            {data
                .change_id
                .clone()
                .map(|change| view! { <p class="muted">"OpenSpec change: "{change}</p> })}
            {data.blocked.clone().map(|blocked| {
                let resume_id = resume_id.clone();
                let stop_id = stop_id.clone();
                view! {
                    <div class="escalation">
                        <p>
                            <strong>"Blocked — "{blocked.case_label.clone()}</strong>
                        </p>
                        <p>{blocked.reason.clone()}</p>
                        <ul class="evidence">
                            {blocked
                                .evidence
                                .iter()
                                .map(|item| view! { <li>{item.clone()}</li> })
                                .collect::<Vec<_>>()}
                        </ul>
                        <div class="card-actions">
                            <button
                                class="button"
                                on:click=move |_| {
                                    run_action(
                                        resume_id.clone(),
                                        crate::app::fns::resume_ticket(resume_id.clone()),
                                        board,
                                        detail,
                                        message,
                                    );
                                }
                            >
                                "Resume"
                            </button>
                            <button
                                class="button"
                                on:click=move |_| {
                                    run_action(
                                        stop_id.clone(),
                                        crate::app::fns::stop_sessions(stop_id.clone()),
                                        board,
                                        detail,
                                        message,
                                    );
                                }
                            >
                                "Stop sessions"
                            </button>
                        </div>
                    </div>
                }
            })}

            <section class="detail-section">
                <h3>"Proposal"</h3>
                {(data.proposal.is_some() && !data.approved).then(|| {
                    view! {
                        <div class="card-actions">
                            <button
                                class="button"
                                title="Record the human approval (Definition of Ready input)"
                                on:click=move |_| {
                                    run_action(
                                        approve_id.clone(),
                                        crate::app::fns::approve_ticket(approve_id.clone()),
                                        board,
                                        detail,
                                        message,
                                    );
                                }
                            >
                                "Approve proposal"
                            </button>
                        </div>
                    }
                })}
                {data
                    .approved
                    .then(|| view! { <p class="badge">"proposal approved"</p> })}
                {match data.proposal.clone() {
                    Some(proposal) => {
                        view! { <pre class="doc">{proposal.content.clone()}</pre> }.into_any()
                    }
                    None => {
                        view! {
                            <div class="missing-proposal">
                                <p>
                                    "No proposal exists yet. The factory requires an approved \
                                     OpenSpec proposal before code is written."
                                </p>
                                // Browsers refuse to navigate to `file://` links from an
                                // http page, so the path is text to copy instead of a link.
                                <p class="muted">"Factory rule — "{factory_rule}</p>
                            </div>
                        }
                            .into_any()
                    }
                }}
            </section>

            <section class="detail-section">
                <h3>"Supplemental docs"</h3>
                {(!data.supplemental_docs.is_empty()).then(|| {
                    view! {
                        <div class="docs">
                            {data
                                .supplemental_docs
                                .iter()
                                .map(|doc| {
                                    view! {
                                        <details class="doc-details">
                                            <summary>{doc.name.clone()}</summary>
                                            <pre class="doc">{doc.content.clone()}</pre>
                                        </details>
                                    }
                                })
                                .collect::<Vec<_>>()}
                        </div>
                    }
                })}
                {data
                    .supplemental_docs
                    .is_empty()
                    .then(|| view! { <p class="muted">"No supplemental documents."</p> })}
            </section>

            {data.test_results.clone().map(test_results_view)}

            <section class="detail-section">
                <h3>"Sessions"</h3>
                {data
                    .openchamber
                    .is_none()
                    .then(|| view! { <p class="badge warn">"OpenChamber not connected"</p> })}
                <ul class="sessions">
                    {data
                        .sessions
                        .iter()
                        .map(|session| {
                            let link =
                                format!("{}/session/{}", deep_link_base, session.session_id);
                            let ticket = data.id.clone();
                            let sid = session.session_id.clone();
                            view! {
                                <li class="session">
                                    <span class="chip">{session.role.clone()}</span>
                                    <span class="muted session-id">{session.session_id.clone()}</span>
                                    {session
                                        .active
                                        .then(|| view! { <span class="dot active" title="generating"></span> })}
                                    {session
                                        .closed
                                        .then(|| view! { <span class="muted">"closed"</span> })}
                                    <a class="link" href=link target="_blank" rel="noopener">
                                        {format!("open in {deep_link_label}")}
                                    </a>
                                    <button
                                        class="button"
                                        on:click=move |_| {
                                            open_transcript_action(
                                                ticket.clone(),
                                                sid.clone(),
                                                transcript_session,
                                                transcript,
                                            );
                                        }
                                    >
                                        "Transcript"
                                    </button>
                                </li>
                            }
                        })
                        .collect::<Vec<_>>()}
                </ul>
                {data
                    .sessions
                    .is_empty()
                    .then(|| view! { <p class="muted">"No sessions yet."</p> })}
                <button
                    class="button"
                    on:click=move |_| {
                        run_action(
                            ticket_id.clone(),
                            crate::app::fns::open_session(ticket_id.clone(), None, None),
                            board,
                            detail,
                            message,
                        );
                    }
                >
                    "Start session"
                </button>
            </section>
        </div>
    }
}

fn transcript_view(
    data: Option<TranscriptData>,
    session_id: String,
    transcript_session: RwSignal<Option<String>>,
    transcript: RwSignal<Option<TranscriptData>>,
) -> impl IntoView {
    view! {
        <div class="transcript">
            <div class="detail-head">
                <h3>"Transcript — "{session_id.clone()}</h3>
                {data
                    .as_ref()
                    .filter(|data| data.generating)
                    .map(|_| view! { <span class="dot active" title="generating"></span> })}
                <button
                    class="button close"
                    title="Close"
                    on:click=move |_| {
                        transcript_session.set(None);
                        transcript.set(None);
                    }
                >
                    "×"
                </button>
            </div>
            {match data {
                Some(data) => {
                    view! {
                        <div class="messages">
                            {data
                                .messages
                                .iter()
                                .map(|entry| {
                                    view! {
                                        <div class=format!("msg msg-{}", entry.role)>
                                            <span class="msg-role">{entry.role.clone()}</span>
                                            <pre class="msg-text">{entry.text.clone()}</pre>
                                        </div>
                                    }
                                })
                                .collect::<Vec<_>>()}
                            {data
                                .messages
                                .is_empty()
                                .then(|| view! { <p class="muted">"No messages yet."</p> })}
                            {data
                                .error
                                .clone()
                                .map(|error| view! { <p class="error-line">{error}</p> })}
                        </div>
                    }
                        .into_any()
                }
                None => view! { <p class="muted">"Loading transcript…"</p> }.into_any(),
            }}
        </div>
    }
}
