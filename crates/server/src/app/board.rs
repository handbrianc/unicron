//! The board island: the one interactive island on the page.
//!
//! SSR-first: the island is fully server-rendered (columns, cards, drill-down
//! on demand), so the board stays readable if hydration fails; after
//! hydration the island subscribes to `/api/events` (SSE) and refetches board
//! and transcript data as events arrive.

use leptos::prelude::*;
use leptos::task::spawn_local;
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
    future::Future,
    sync::{Arc, Mutex, MutexGuard},
};

use crate::dto::{
    AttestationWarningInfo, BestPracticesAuditInfo, BlockedInfo, BoardData, BrowserVerificationDto,
    COLUMNS, ChangedFileDto, CompactAttestationInfo, EnvironmentPreflightDto, FileDiffDto,
    GateRefusalDto, HostToolInstallItemInfo, IntakeInfo, IntentClaimDto, IntentProofDto,
    KeptPieceInfo, LifecycleDto, MutationError, OmittedPieceInfo, PIPELINE, PlannedSuiteDto,
    PrdDiscoveryRecordDto, PrdDiscoveryTicketDto, ProofArtifactDto, QaAdherenceInfo,
    SuiteResultDto, TestResultsDto, TicketChangesDto, TicketDetail, TicketSummary, TranscriptData,
    TranscriptMessage, TranscriptModel, TranscriptPart, VerificationPlanDto, parse_session_model,
};

/// Accessible theme toggle in the topbar. Its first render is deterministic on
/// both server and client; after hydration an effect reads the effective
/// appearance from the root `data-theme` attribute / `matchMedia` and keeps the
/// accessible name and `aria-pressed` accurate. Clicking flips the appearance
/// immediately, marks the root, and tries to persist the explicit choice.
#[island]
pub fn ThemeToggle() -> impl IntoView {
    let dark = RwSignal::new(false);
    let ready = RwSignal::new(false);

    #[cfg(feature = "hydrate")]
    sync_theme_toggle(dark, ready);

    view! {
        <button
            type="button"
            class="button theme-toggle"
            data-testid="theme-toggle"
            data-theme-ready=move || if ready.get() { "true" } else { "false" }
            aria-pressed=move || if dark.get() { "true" } else { "false" }.to_string()
            on:click=move |_| toggle_theme_action(dark)
        >
            <span class="theme-toggle-icon" aria-hidden="true"></span>
            <span class="theme-toggle-text">"Dark mode"</span>
        </button>
    }
}

#[cfg(feature = "hydrate")]
fn root_element() -> Option<web_sys::Element> {
    web_sys::window()?.document()?.document_element()
}

/// Tell the deferred terminal glue script to show or remove the topbar host
/// shell launcher immediately after the persisted opt-out setting changes.
#[cfg(feature = "hydrate")]
fn sync_terminal_launcher(enabled: bool) {
    use wasm_bindgen::JsCast;
    let Some(window) = web_sys::window() else {
        return;
    };
    let Ok(value) = web_sys::js_sys::Reflect::get(
        &window,
        &wasm_bindgen::JsValue::from_str("unicronHostTerminalSetEnabled"),
    ) else {
        return;
    };
    let Some(function) = value.dyn_ref::<web_sys::js_sys::Function>() else {
        return;
    };
    let _ = function.call1(&window, &wasm_bindgen::JsValue::from_bool(enabled));
}

#[cfg(feature = "hydrate")]
fn explicit_theme() -> Option<String> {
    let value = root_element()?.get_attribute("data-theme")?;
    matches!(value.as_str(), "light" | "dark").then_some(value)
}

#[cfg(feature = "hydrate")]
fn system_prefers_dark() -> bool {
    web_sys::window()
        .and_then(|window| {
            window
                .match_media("(prefers-color-scheme: dark)")
                .ok()
                .flatten()
        })
        .is_some_and(|query| query.matches())
}

#[cfg(feature = "hydrate")]
fn effective_theme() -> &'static str {
    match explicit_theme().as_deref() {
        Some("dark") => "dark",
        Some("light") => "light",
        _ if system_prefers_dark() => "dark",
        _ => "light",
    }
}

#[cfg(feature = "hydrate")]
fn sync_theme_toggle(dark: RwSignal<bool>, ready: RwSignal<bool>) {
    use wasm_bindgen::prelude::*;

    Effect::new(move |_| {
        dark.set(effective_theme() == "dark");
        ready.set(true);

        let Some(window) = web_sys::window() else {
            return;
        };
        let Ok(Some(query)) = window.match_media("(prefers-color-scheme: dark)") else {
            return;
        };
        // Keep the toggle accurate when the OS preference changes, but only
        // while no explicit choice is set on the root (CSS listens to that
        // attribute itself when it is present).
        let listener = Closure::<dyn FnMut()>::new(move || {
            if explicit_theme().is_none() {
                dark.set(system_prefers_dark());
            }
        });
        query.set_onchange(Some(listener.as_ref().unchecked_ref()));
        // Page-lifetime control: the browser needs the callback to stay alive.
        listener.forget();
    });
}

#[cfg(feature = "hydrate")]
fn toggle_theme_action(dark: RwSignal<bool>) {
    let next = if effective_theme() == "dark" {
        "light"
    } else {
        "dark"
    };
    if let Some(root) = root_element() {
        let _ = root.set_attribute("data-theme", next);
    }
    if let Some(window) = web_sys::window()
        && let Ok(Some(storage)) = window.local_storage()
    {
        // Storage failures (private mode, blocked cookies) only lose
        // persistence; the in-page attribute above still switches the theme.
        let _ = storage.set_item(crate::app::THEME_STORAGE_KEY, next);
    }
    dark.set(next == "dark");
}

#[cfg(not(feature = "hydrate"))]
fn toggle_theme_action(_dark: RwSignal<bool>) {}

/// The board: columns left to right, one card per ticket.
#[island]
pub fn BoardIsland(initial: BoardData) -> impl IntoView {
    let board = RwSignal::new(initial);
    // Keep the topbar host-shell launcher synchronized with the effective
    // terminal setting whenever the board state updates (settings toggle,
    // another tab's change, or a refetch).
    #[cfg(feature = "hydrate")]
    Effect::new(move |_| {
        sync_terminal_launcher(board.get().terminal_enabled);
    });
    let detail = RwSignal::new(None::<TicketDetail>);
    let transcript_session = RwSignal::new(None::<String>);
    let transcript_ticket = RwSignal::new(None::<String>);
    let transcript = RwSignal::new(None::<TranscriptData>);
    let transcript_refresh = Arc::new(TranscriptRefreshState::default());
    let board_refresh = Arc::new(BoardRefreshState::default());
    let detail_refresh = Arc::new(DetailRefreshState::default());
    let message = RwSignal::new(None::<String>);
    let new_title = RwSignal::new(String::new());
    let new_change = RwSignal::new(String::new());
    let new_goal = RwSignal::new(String::new());
    let new_constraints = RwSignal::new(String::new());
    let new_acceptance = RwSignal::new(String::new());

    // Project binding (design D7): the create-project form's state. While the
    // instance is unbound the form is always visible; while bound it stays
    // collapsed until the "New project" affordance reveals it.
    let new_project_name = RwSignal::new(String::new());
    let show_project_form = RwSignal::new(false);
    let project_pending = RwSignal::new(false);
    // The submitted name while the local create call is in flight: the status
    // panel can name the project before the first poll response carries the
    // server-derived progress.
    let project_pending_name = RwSignal::new(None::<String>);
    let project_error = RwSignal::new(None::<String>);
    let project_notice = RwSignal::new(None::<String>);
    // Switching the active project is a separate lock from creating one; it
    // blocks a second activation click while the server fn is in flight.
    let project_switch_pending = RwSignal::new(false);

    // PRD discovery panel (prd-discovery design D6): available only while a
    // project is bound. State lives here so the panel keeps its upload/proof
    // feedback; the memo keeps board refetches from recreating its controls.
    let prd_pending = RwSignal::new(false);
    let prd_status = RwSignal::new(None::<String>);
    let prd_result = RwSignal::new(None::<PrdDiscoveryRecordDto>);
    let prd_error = RwSignal::new(None::<MutationError>);
    // Instance-level auto-approval setting (kanban-board spec): a second lock
    // keeps a click from racing a duplicate server call while persisting.
    let auto_approve_pending = RwSignal::new(false);
    // Persisted host-terminal UI opt-out setting: same duplicate-call lock;
    // disabled while an explicit UNICRON_TERMINAL environment override wins.
    let terminal_opt_out_pending = RwSignal::new(false);
    let project_bound = Memo::new(move |_| board.get().project.is_some());

    // --- live updates (client only; a no-op while rendering on the server) ---
    connect_events(
        board,
        board_refresh.clone(),
        detail,
        detail_refresh.clone(),
        transcript_session,
        transcript_ticket,
        transcript,
        transcript_refresh.clone(),
    );
    watch_prd_discovery(board, prd_result);
    // Every project switch — a local activation, a create through "New
    // project", or another tab's switch reflected by a board refetch — must
    // close the old project's panes and invalidate their in-flight requests,
    // not only the local activation button's success path.
    #[cfg(feature = "hydrate")]
    watch_board_project(
        board,
        detail,
        detail_refresh.clone(),
        transcript_session,
        transcript_ticket,
        transcript,
        transcript_refresh.clone(),
    );
    let project_board_refresh = board_refresh.clone();
    let prd_board_refresh = board_refresh.clone();
    let create_board_refresh = board_refresh.clone();
    let cards_board_refresh = board_refresh.clone();
    let cards_detail_refresh = detail_refresh.clone();
    let detail_board_refresh = board_refresh.clone();
    let detail_action_refresh = detail_refresh.clone();
    let detail_transcript_refresh = transcript_refresh.clone();
    let pane_refresh = transcript_refresh.clone();
    let activate_board_refresh = board_refresh.clone();
    let activate_detail_refresh = detail_refresh.clone();
    let activate_transcript_refresh = transcript_refresh.clone();

    // --- layout -------------------------------------------------------------
    view! {
        <div class="board-wrap">
            // Project binding (design D7): the island renders its own project
            // strip above the columns — while unbound it is the create-project
            // panel (the only way to bind the instance, so it renders first),
            // while bound it collapses to a topbar row with the active path
            // and a new-project affordance. Server-rendered with the island,
            // so the page reads without JS.
            //
            // The form itself is a static node below the reactive strip: the
            // strip re-renders on every board refetch, and a form inside it
            // would re-create the name input mid-keystroke (focus and caret
            // lost on every SSE event). Only visibility is reactive — the
            // `hidden` attribute — so one input serves both states.
            <section
                class="project-area"
                class:unbound=move || board.get().project.is_none()
            >
                {move || {
                    match board.get().project {
                        Some(path) => {
                            let full_path = path.clone();
                            view! {
                                <div class="project-topbar">
                                    <span class="project-label">"Project"</span>
                                    <span
                                        class="project-path"
                                        data-testid="project-path"
                                        title=full_path
                                    >
                                        {path}
                                    </span>
                                    <button
                                        class="button project-toggle"
                                        data-testid="new-project-toggle"
                                        on:click=move |_| toggle_project_form(
                                            show_project_form,
                                            project_error,
                                            project_notice,
                                        )
                                    >
                                        {move || {
                                            if show_project_form.get() {
                                                "Cancel".to_string()
                                            } else {
                                                "New project".to_string()
                                            }
                                        }}
                                    </button>
                                </div>
                            }
                                .into_any()
                        }
                        None => {
                            view! {
                                <div class="project-intro">
                                    <p class="project-heading">"No project bound"</p>
                                    <p class="muted">
                                        "Create a project to start: the factory creates \
                                         the project folder on the projects volume, and the \
                                         name becomes the top-level folder."
                                    </p>
                                </div>
                            }
                                .into_any()
                        }
                    }
                }}

                // Available projects on the projects root (design D7): a
                // wrapping row of switch controls under the active-project
                // topbar. SSR-first — plain buttons showing the project name
                // and carrying its full path as the title; hydration wires
                // activation through the server fn.
                {move || {
                    let data = board.get();
                    let active_project = data.project;
                    let projects = data.projects;
                    if projects.is_empty() {
                        return None;
                    }
                    let buttons = projects
                        .into_iter()
                        .map(|project| {
                            let is_active = active_project.as_deref()
                                == Some(project.path.as_str());
                            let name = project.name;
                            let click_name = name.clone();
                            let testid = project_switch_testid(&name);
                            let title_path = project.path;
                            let switch_board_refresh = activate_board_refresh.clone();
                            let switch_detail_refresh = activate_detail_refresh.clone();
                            let switch_transcript_refresh = activate_transcript_refresh.clone();
                            view! {
                                <button
                                    type="button"
                                    class="project-switch"
                                    class:active=is_active
                                    data-testid=testid
                                    aria-current=move || {
                                        if is_active { "true" } else { "false" }
                                            .to_string()
                                    }
                                    title=title_path
                                    disabled=move || {
                                        is_active || project_switch_pending.get()
                                    }
                                    on:click=move |_| activate_project_action(
                                        click_name.clone(),
                                        project_switch_pending,
                                        new_project_name,
                                        show_project_form,
                                        project_error,
                                        project_notice,
                                        new_title,
                                        new_change,
                                        new_goal,
                                        new_constraints,
                                        new_acceptance,
                                        board,
                                        switch_board_refresh.clone(),
                                        detail,
                                        switch_detail_refresh.clone(),
                                        transcript_session,
                                        transcript_ticket,
                                        transcript,
                                        switch_transcript_refresh.clone(),
                                        message,
                                    )
                                >
                                    <span class="project-switch-name">{name}</span>
                                </button>
                            }
                        })
                        .collect::<Vec<_>>();
                    Some(
                        view! {
                            <div class="project-switcher">
                                <div
                                    class="project-list"
                                    role="group"
                                    aria-label="Available projects"
                                >
                                    {buttons}
                                </div>
                                <p class="project-switch-hint muted">
                                    "Board shows only the active project's tickets."
                                </p>
                            </div>
                        },
                    )
                }}

                <div
                    class="project-form"
                    hidden=move || board.get().project.is_some() && !show_project_form.get()
                >
                    <input
                        class="input"
                        placeholder="Project name"
                        data-testid="create-project-name"
                        disabled=move || project_creation_controls_locked(project_pending, board)
                        bind:value=new_project_name
                    />
                    <button
                        class="button primary"
                        data-testid="create-project-submit"
                        disabled=move || project_creation_controls_locked(project_pending, board)
                        on:click=move |_| create_project_action(
                            new_project_name,
                            project_pending,
                            project_pending_name,
                            show_project_form,
                            project_error,
                            project_notice,
                            board,
                            project_board_refresh.clone(),
                        )
                    >
                        "Create project"
                    </button>
                </div>

                {move || {
                    let local_pending = project_pending.get();
                    let Some(progress) = board.get().project_creation else {
                        if !local_pending {
                            return None;
                        }
                        let name = project_pending_name.get().unwrap_or_else(|| {
                            new_project_name.get().trim().to_string()
                        });
                        let name_line = (!name.is_empty()).then(|| {
                            view! {
                                <p class="creation-step">{format!("Project: \"{name}\"")}</p>
                            }
                        });
                        return Some(
                            view! {
                                <div
                                    class="project-creation-progress"
                                    data-testid="project-creation-progress"
                                    data-step="preparing"
                                    data-state="starting"
                                    role="status"
                                    aria-live="polite"
                                >
                                    <span class="creation-spinner" aria-hidden="true"></span>
                                    <div class="creation-body">
                                        <p class="creation-title">
                                            "Starting project creation…"
                                        </p>
                                        {name_line}
                                    </div>
                                </div>
                            }
                            .into_any(),
                        );
                    };
                    let active = progress.active;
                    let name = progress.name;
                    let step = progress.step;
                    let step_label = creation_step_label(&step);
                    let init_hint = (step == "opencode_init").then_some(
                        "OpenCode /init writes AGENTS.md and can take a few minutes.",
                    );
                    if active || local_pending {
                        Some(
                            view! {
                                <div
                                    class="project-creation-progress"
                                    data-testid="project-creation-progress"
                                    data-step=step
                                    data-state="active"
                                    role="status"
                                    aria-live="polite"
                                >
                                    <span class="creation-spinner" aria-hidden="true"></span>
                                    <div class="creation-body">
                                        <p class="creation-title">
                                            {format!("Creating project \"{name}\"…")}
                                        </p>
                                        <p class="creation-step">{step_label}</p>
                                        {init_hint.map(|hint| {
                                            view! {
                                                <p class="creation-hint muted">{hint}</p>
                                            }
                                        })}
                                    </div>
                                </div>
                            }
                            .into_any(),
                        )
                    } else {
                        Some(
                            view! {
                                <div
                                    class="project-creation-progress"
                                    data-testid="project-creation-progress"
                                    data-step=step
                                    data-state="paused"
                                    role="status"
                                    aria-live="polite"
                                >
                                    <span class="creation-pause" aria-hidden="true"></span>
                                    <div class="creation-body">
                                        <p class="creation-title">
                                            {format!("Project \"{name}\" creation paused")}
                                        </p>
                                        <p class="creation-step">
                                            {format!("Paused at: {step_label}")}
                                        </p>
                                        {init_hint.map(|hint| {
                                            view! {
                                                <p class="creation-hint muted">{hint}</p>
                                            }
                                        })}
                                        <p class="creation-hint muted">
                                            "Submit the same project name again to resume."
                                        </p>
                                    </div>
                                </div>
                            }
                            .into_any(),
                        )
                    }
                }}

                {move || {
                    project_error.get().map(|text| view! { <p class="error-line">{text}</p> })
                }}
                {move || {
                    project_notice
                        .get()
                        .map(|text| view! { <p class="muted project-notice">{text}</p> })
                }}
            </section>

            {move || {
                project_bound.get().then(|| {
                    auto_approve_toggle(board, auto_approve_pending, message)
                })
            }}

            {move || {
                project_bound.get().then(|| {
                    terminal_opt_out_toggle(board, terminal_opt_out_pending, message)
                })
            }}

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
                    new_goal,
                    new_constraints,
                    new_acceptance,
                    board,
                    create_board_refresh.clone(),
                    message,
                )>"Create ticket"</button>
            </div>

            // Guided intake (design D1): the optional creation details, a
            // second row under the title/change-id controls. The goal is
            // free text; the textareas go through as raw multi-line text and
            // the server splits them one entry per line.
            <div class="board-toolbar create-intake">
                <input
                    class="input"
                    placeholder="Goal (optional)"
                    data-testid="create-goal"
                    bind:value=new_goal
                />
                <textarea
                    class="input"
                    rows=3
                    placeholder="Constraints (one per line)"
                    data-testid="create-constraints"
                    bind:value=new_constraints
                />
                <textarea
                    class="input"
                    rows=3
                    placeholder="Acceptance criteria (one per line)"
                    data-testid="create-acceptance"
                    bind:value=new_acceptance
                />
            </div>

            {move || {
                project_bound.get().then(|| {
                    prd_discovery_panel(
                        board,
                        prd_board_refresh.clone(),
                        prd_pending,
                        prd_status,
                        prd_result,
                        prd_error,
                    )
                })
            }}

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
                                                card_view(
                                                    ticket,
                                                    board,
                                                    cards_board_refresh.clone(),
                                                    detail,
                                                    cards_detail_refresh.clone(),
                                                    message,
                                                )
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
                let data = board.get();
                (data.tickets.is_empty()).then(|| {
                    let active_name = data.project.as_deref().and_then(|active_path| {
                        data.projects
                            .iter()
                            .find(|project| project.path == active_path)
                            .map(|project| project.name.clone())
                    });
                    let hint = empty_board_hint(active_name.as_deref(), data.project.is_some());
                    view! { <p class="empty-hint">{hint}</p> }
                })
            }}

            {move || {
                detail.get().map(|data| {
                    detail_view(
                        data,
                        board,
                        detail_board_refresh.clone(),
                        detail,
                        detail_action_refresh.clone(),
                        message,
                        transcript_session,
                        transcript_ticket,
                        transcript,
                        detail_transcript_refresh.clone(),
                    )
                })
            }}

            {move || {
                transcript_session.get().map(|session_id| {
                    transcript_view(
                        transcript.get(),
                        session_id,
                        transcript_session,
                        transcript_ticket,
                        transcript,
                        pane_refresh.clone(),
                    )
                })
            }}
        </div>
    }
}

/// Accessible toggle for the persisted `auto_approve_proposals` setting. The
/// SSR render shows the persisted state (and hydration reconciles from the same
/// board signal); clicking flips the desired state through the settings server
/// fn, applies the returned value to the board signal, and surfaces failures on
/// the board's message line.
fn auto_approve_toggle(
    board: RwSignal<BoardData>,
    pending: RwSignal<bool>,
    message: RwSignal<Option<String>>,
) -> impl IntoView {
    let is_on = move || board.get().auto_approve_proposals;
    view! {
        <div class="auto-approve-setting" data-testid="auto-approve-setting">
            <button
                type="button"
                class="button auto-approve-toggle"
                data-testid="auto-approve-toggle"
                aria-pressed=move || if is_on() { "true" } else { "false" }.to_string()
                aria-describedby="auto-approve-hint"
                title="Toggle whether proposals are approved automatically"
                disabled=move || pending.get()
                on:click=move |_| toggle_auto_approve_action(board, pending, message)
            >
                <span class="auto-approve-track" aria-hidden="true"></span>
                <span class="auto-approve-label">"Auto-approve proposals"</span>
                <span class="auto-approve-state" aria-hidden="true">
                    {move || if is_on() { "On" } else { "Off" }}
                </span>
            </button>
            <p id="auto-approve-hint" class="auto-approve-hint muted">
                {move || {
                    if is_on() {
                        "On — proposals are approved automatically."
                    } else {
                        "Off — proposals require human approval."
                    }
                }}
            </p>
        </div>
    }
}

fn toggle_auto_approve_action(
    board: RwSignal<BoardData>,
    pending: RwSignal<bool>,
    message: RwSignal<Option<String>>,
) {
    spawn_local(async move {
        if pending.get_untracked() {
            return;
        }
        let next = !board.get_untracked().auto_approve_proposals;
        pending.set(true);
        let result = crate::app::fns::set_auto_approve_proposals(next).await;
        pending.set(false);
        match result {
            Ok(enabled) => {
                board.update(|data| data.auto_approve_proposals = enabled);
                message.set(None);
            }
            Err(error) => message.set(Some(error.to_string())),
        }
    });
}

/// Accessible toggle for the persisted `terminal_opt_out` setting. Shows the
/// effective state and its source: an explicit `UNICRON_TERMINAL` environment
/// override takes precedence and disables the control, otherwise the persisted
/// opt-out (default off = host shell enabled by default) decides. Clicking
/// persists the desired opt-out through the settings server fn and applies the
/// returned resolved settings to the board signal.
fn terminal_opt_out_toggle(
    board: RwSignal<BoardData>,
    pending: RwSignal<bool>,
    message: RwSignal<Option<String>>,
) -> impl IntoView {
    let is_opt_out = move || board.get().terminal_opt_out;
    let env_override = move || board.get().terminal_env_override;
    let env_locked = move || env_override().is_some();
    view! {
        <div class="auto-approve-setting terminal-opt-out-setting" data-testid="terminal-opt-out-setting">
            <button
                type="button"
                class="button auto-approve-toggle terminal-opt-out-toggle"
                data-testid="terminal-opt-out-toggle"
                aria-pressed=move || if is_opt_out() { "true" } else { "false" }.to_string()
                aria-describedby="terminal-opt-out-hint"
                title="Toggle the persisted host shell opt-out"
                disabled=move || pending.get() || env_locked()
                on:click=move |_| toggle_terminal_opt_out_action(board, pending, message)
            >
                <span class="auto-approve-track" aria-hidden="true"></span>
                <span class="auto-approve-label">"Host shell opt-out"</span>
                <span class="auto-approve-state" aria-hidden="true">
                    {move || if is_opt_out() { "On" } else { "Off" }}
                </span>
            </button>
            <p
                id="terminal-opt-out-hint"
                class="auto-approve-hint muted"
                data-testid="terminal-opt-out-hint"
            >
                {move || match (env_override(), is_opt_out()) {
                    (Some(true), _) => {
                        "Environment override UNICRON_TERMINAL=1 takes precedence: the host \
                         shell is effectively enabled and the persisted opt-out is ignored."
                    }
                    (Some(false), _) => {
                        "Environment override UNICRON_TERMINAL=0 takes precedence: the host \
                         shell is effectively disabled and the persisted opt-out is ignored."
                    }
                    (None, true) => {
                        "Effective: disabled — persisted host shell opt-out is on (no \
                         environment override). The terminal endpoint refuses connections."
                    }
                    (None, false) => {
                        "Effective: enabled — enabled by default (no environment override). \
                         Turn on this opt-out to persist disabling the host shell until \
                         re-enabled."
                    }
                }}
            </p>
        </div>
    }
}

fn toggle_terminal_opt_out_action(
    board: RwSignal<BoardData>,
    pending: RwSignal<bool>,
    message: RwSignal<Option<String>>,
) {
    spawn_local(async move {
        if pending.get_untracked() || board.get_untracked().terminal_env_override.is_some() {
            return;
        }
        let next = !board.get_untracked().terminal_opt_out;
        pending.set(true);
        let result = crate::app::fns::set_terminal_opt_out(next).await;
        pending.set(false);
        match result {
            Ok(settings) => {
                board.update(|data| {
                    data.terminal_enabled = settings.terminal_enabled;
                    data.terminal_opt_out = settings.terminal_opt_out;
                    data.terminal_env_override = settings.terminal_env_override;
                    data.auto_approve_proposals = settings.auto_approve_proposals;
                });
                message.set(None);
            }
            Err(error) => message.set(Some(error.to_string())),
        }
    });
}

// --- PRD discovery panel (prd-discovery design D6) ------------------------------

/// The supported file extensions offered by the native PRD file picker.
const PRD_DISCOVERY_ACCEPT: &str =
    ".md,.markdown,.pdf,.docx,.pptx,.xlsx,.drawio,.html,.htm,.xhtml,.xml";

/// Mirrors `unicron_core::prd_discovery::MAX_PRD_PROMOTE_IDEAS`: the server
/// rejects promotion requests over 32 candidates, so the UI prevents selecting
/// more than this many at once.
const PRD_PROMOTE_SELECTION_LIMIT: usize = 32;

/// The bound-board PRD discovery panel: a native multi-file input, a submit
/// button disabled while the upload/proof is in flight, a polite status
/// region, and result/error sections. The caller gates it on a bound project.
fn prd_discovery_panel(
    board: RwSignal<BoardData>,
    board_refresh: Arc<BoardRefreshState>,
    pending: RwSignal<bool>,
    status: RwSignal<Option<String>>,
    result: RwSignal<Option<PrdDiscoveryRecordDto>>,
    error: RwSignal<Option<MutationError>>,
) -> impl IntoView {
    let file_input = NodeRef::<leptos::html::Input>::new();
    view! {
        <section
            class="prd-discovery"
            data-testid="prd-discovery-panel"
            aria-labelledby="prd-discovery-heading"
        >
            <div class="prd-discovery-head">
                <h2 id="prd-discovery-heading" class="prd-discovery-title">
                    "PRD discovery"
                </h2>
                <p class="prd-discovery-hint muted">
                    "Upload PRD documents to preview and verify extracted requirements \
                     and idea candidates before any tickets exist. Verified discoveries \
                     are promoted automatically into idea tickets in evaluated work order, \
                     in batches of up to 32 as earlier tickets finish; up to the configured \
                     active-ticket window is worked at a time and no selection is required. \
                     Related ideas are promoted together as a group; an optional manual \
                     batch override (max 32) below promotes the whole group of any selected \
                     member."
                </p>
            </div>
            <div class="prd-discovery-controls">
                <label class="prd-discovery-label" for="prd-discovery-files">
                    "PRD documents"
                </label>
                <input
                    id="prd-discovery-files"
                    class="input prd-discovery-files"
                    type="file"
                    multiple=true
                    accept=PRD_DISCOVERY_ACCEPT
                    data-testid="prd-discovery-files"
                    node_ref=file_input
                    disabled=move || pending.get()
                />
                <button
                    type="button"
                    class="button primary prd-discovery-submit"
                    data-testid="prd-discovery-submit"
                    disabled=move || pending.get()
                    on:click=move |_| {
                        run_prd_discovery(file_input, pending, status, result, error)
                    }
                >
                    "Run PRD discovery"
                </button>
            </div>
            <div
                class="prd-discovery-status"
                data-testid="prd-discovery-status"
                role="status"
                aria-live="polite"
            >
                {move || {
                    status.get().map(|text| {
                        view! { <p class="prd-discovery-status-text">{text}</p> }
                    })
                }}
            </div>
            {move || {
                result.get().map(|record| {
                    prd_discovery_result_view(
                        record,
                        pending,
                        status,
                        result,
                        error,
                        board,
                        board_refresh.clone(),
                    )
                })
            }}
            {move || error.get().map(prd_discovery_error_view)}
        </section>
    }
}

fn run_prd_discovery(
    file_input: NodeRef<leptos::html::Input>,
    pending: RwSignal<bool>,
    status: RwSignal<Option<String>>,
    result: RwSignal<Option<PrdDiscoveryRecordDto>>,
    error: RwSignal<Option<MutationError>>,
) {
    spawn_local(async move {
        if pending.get_untracked() {
            return;
        }
        error.set(None);
        result.set(None);
        pending.set(true);
        status.set(Some(
            "Uploading PRD documents and verifying the discovery preview…".to_string(),
        ));
        match submit_prd_files(file_input).await {
            Ok(record) => {
                pending.set(false);
                let verified = record.proof.as_ref().is_some_and(|proof| proof.verified);
                status.set(Some(if verified {
                    "Proof verified. Automatic promotion is running in evaluated work order in batches of up to 32; up to the configured active-ticket window is worked at a time and no selection is required. Progress updates as earlier tickets finish."
                        .to_string()
                } else {
                    "PRD discovery finished, but the proof is not verified; promotion is disabled."
                        .to_string()
                }));
                result.set(Some(record));
                // Upload only stores/verifies the preview and creates no
                // tickets, so the board does not change here. Promotion below
                // refetches it after idea tickets are created.
            }
            Err(failure) => {
                pending.set(false);
                status.set(None);
                error.set(Some(failure));
            }
        }
    });
}

/// Uploads the selected files as multipart `files` fields to the PRD
/// discovery API from the hydrated island.
#[cfg(feature = "hydrate")]
async fn submit_prd_files(
    file_input: NodeRef<leptos::html::Input>,
) -> Result<PrdDiscoveryRecordDto, MutationError> {
    let input = file_input
        .get()
        .ok_or_else(|| MutationError::new("invalid_input", "PRD file input is not available"))?;
    let files = input
        .files()
        .ok_or_else(|| MutationError::new("invalid_input", "Select at least one PRD document."))?;
    if files.length() == 0 {
        return Err(MutationError::new(
            "invalid_input",
            "Select at least one PRD document.",
        ));
    }
    let form = web_sys::FormData::new().map_err(|error| {
        MutationError::internal(format!(
            "could not build PRD upload form data: {}",
            js_error_text(&error)
        ))
    })?;
    for index in 0..files.length() {
        let file = files
            .get(index)
            .ok_or_else(|| MutationError::internal("could not read a selected PRD file"))?;
        form.append_with_blob_and_filename("files", &file, &file.name())
            .map_err(|error| {
                MutationError::internal(format!(
                    "could not append PRD file `{}`: {}",
                    file.name(),
                    js_error_text(&error)
                ))
            })?;
    }
    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    init.set_body_opt_form_data(Some(&form));
    let request =
        web_sys::Request::new_with_str_and_init("/api/prd/discovery", &init).map_err(|error| {
            MutationError::internal(format!(
                "could not create PRD upload request: {}",
                js_error_text(&error)
            ))
        })?;
    fetch_prd_record(request, "PRD discovery").await
}

/// Send a PRD discovery request and parse either the updated discovery record
/// or the structured `MutationError` body from the hydrated island.
#[cfg(feature = "hydrate")]
async fn fetch_prd_record(
    request: web_sys::Request,
    context: &str,
) -> Result<PrdDiscoveryRecordDto, MutationError> {
    use wasm_bindgen::JsCast;

    let window = web_sys::window()
        .ok_or_else(|| MutationError::internal("browser window is not available"))?;
    let response_value = wasm_bindgen_futures::JsFuture::from(window.fetch_with_request(&request))
        .await
        .map_err(|error| {
            MutationError::internal(format!(
                "{context} request failed: {}",
                js_error_text(&error)
            ))
        })?;
    let response: web_sys::Response = response_value
        .dyn_into()
        .map_err(|_| MutationError::internal(format!("unexpected {context} response")))?;
    let status = response.status();
    let body_promise = response.text().map_err(|error| {
        MutationError::internal(format!(
            "could not read {context} response: {}",
            js_error_text(&error)
        ))
    })?;
    let body_value = wasm_bindgen_futures::JsFuture::from(body_promise)
        .await
        .map_err(|error| {
            MutationError::internal(format!(
                "could not read {context} response: {}",
                js_error_text(&error)
            ))
        })?;
    let body = body_value.as_string().unwrap_or_default();
    if (200..300).contains(&status) {
        serde_json::from_str::<PrdDiscoveryRecordDto>(&body).map_err(|error| {
            MutationError::internal(format!("invalid {context} response: {error}"))
        })
    } else {
        Err(parse_prd_error_body(status, &body))
    }
}

/// Promote selected idea candidates from a verified PRD discovery preview into
/// idea tickets from the hydrated island.
#[cfg(feature = "hydrate")]
async fn promote_prd_ideas(
    discovery_id: &str,
    idea_ids: Vec<String>,
) -> Result<PrdDiscoveryRecordDto, MutationError> {
    let body = serde_json::to_string(&crate::dto::PrdDiscoveryPromoteRequest { idea_ids })
        .map_err(|error| {
            MutationError::internal(format!("could not encode PRD promotion request: {error}"))
        })?;
    let headers = web_sys::js_sys::Object::new();
    web_sys::js_sys::Reflect::set(
        &headers,
        &wasm_bindgen::JsValue::from_str("Content-Type"),
        &wasm_bindgen::JsValue::from_str("application/json"),
    )
    .map_err(|error| {
        MutationError::internal(format!(
            "could not set PRD promotion headers: {}",
            js_error_text(&error)
        ))
    })?;
    let init = web_sys::RequestInit::new();
    init.set_method("POST");
    init.set_headers_record_from_str_to_str(&headers);
    init.set_body(&wasm_bindgen::JsValue::from_str(&body));
    let url = format!("/api/prd/discovery/{discovery_id}/promote");
    let request = web_sys::Request::new_with_str_and_init(&url, &init).map_err(|error| {
        MutationError::internal(format!(
            "could not create PRD promotion request: {}",
            js_error_text(&error)
        ))
    })?;
    fetch_prd_record(request, "PRD idea promotion").await
}

/// Delete an unpromoted idea candidate (and its covered document intents) from
/// a PRD discovery preview from the hydrated island.
#[cfg(feature = "hydrate")]
async fn delete_prd_idea(
    discovery_id: &str,
    idea_id: &str,
) -> Result<PrdDiscoveryRecordDto, MutationError> {
    let encoded_idea_id = String::from(web_sys::js_sys::encode_uri_component(idea_id));
    let init = web_sys::RequestInit::new();
    init.set_method("DELETE");
    let url = format!("/api/prd/discovery/{discovery_id}/ideas/{encoded_idea_id}");
    let request = web_sys::Request::new_with_str_and_init(&url, &init).map_err(|error| {
        MutationError::internal(format!(
            "could not create PRD intent deletion request: {}",
            js_error_text(&error)
        ))
    })?;
    fetch_prd_record(request, "PRD intent deletion").await
}

/// Refetch a stored PRD discovery result from the hydrated island so automatic
/// promotion progress advances without a page reload.
#[cfg(feature = "hydrate")]
async fn fetch_prd_discovery(discovery_id: &str) -> Result<PrdDiscoveryRecordDto, MutationError> {
    let init = web_sys::RequestInit::new();
    init.set_method("GET");
    let url = format!("/api/prd/discovery/{discovery_id}");
    let request = web_sys::Request::new_with_str_and_init(&url, &init).map_err(|error| {
        MutationError::internal(format!(
            "could not create PRD discovery refresh request: {}",
            js_error_text(&error)
        ))
    })?;
    fetch_prd_record(request, "PRD discovery refresh").await
}

#[cfg(feature = "hydrate")]
fn js_error_text(error: &wasm_bindgen::JsValue) -> String {
    error
        .as_string()
        .filter(|text| !text.is_empty())
        .unwrap_or_else(|| format!("{error:?}"))
}

#[cfg(feature = "hydrate")]
fn parse_prd_error_body(status: u16, body: &str) -> MutationError {
    serde_json::from_str::<MutationError>(body).unwrap_or_else(|_| {
        let trimmed = body.trim();
        let message = if trimmed.is_empty() {
            format!("PRD discovery failed with HTTP {status}")
        } else {
            trimmed.to_string()
        };
        MutationError::new("invalid_input", message)
    })
}

/// The SSR twin: the panel markup renders without JS, but uploading requires
/// the hydrated island (and its interactive file input).
#[cfg(not(feature = "hydrate"))]
async fn submit_prd_files(
    _file_input: NodeRef<leptos::html::Input>,
) -> Result<PrdDiscoveryRecordDto, MutationError> {
    Err(MutationError::internal(
        "PRD discovery upload requires the hydrated dashboard",
    ))
}

/// The SSR twin: promotion requires the hydrated island.
#[cfg(not(feature = "hydrate"))]
async fn promote_prd_ideas(
    _discovery_id: &str,
    _idea_ids: Vec<String>,
) -> Result<PrdDiscoveryRecordDto, MutationError> {
    Err(MutationError::internal(
        "PRD idea promotion requires the hydrated dashboard",
    ))
}

/// The SSR twin: intent deletion requires the hydrated island.
#[cfg(not(feature = "hydrate"))]
async fn delete_prd_idea(
    _discovery_id: &str,
    _idea_id: &str,
) -> Result<PrdDiscoveryRecordDto, MutationError> {
    Err(MutationError::internal(
        "PRD intent deletion requires the hydrated dashboard",
    ))
}

#[allow(clippy::too_many_arguments)]
fn run_promote_prd_ideas(
    discovery_id: String,
    idea_ids: Vec<String>,
    pending: RwSignal<bool>,
    status: RwSignal<Option<String>>,
    result: RwSignal<Option<PrdDiscoveryRecordDto>>,
    error: RwSignal<Option<MutationError>>,
    board: RwSignal<BoardData>,
    board_refresh: Arc<BoardRefreshState>,
) {
    spawn_local(async move {
        if pending.get_untracked() {
            return;
        }
        let promoted_count = idea_ids.len();
        error.set(None);
        pending.set(true);
        status.set(Some(
            "Promoting selected idea candidates; selecting one member promotes its whole group…"
                .to_string(),
        ));
        match promote_prd_ideas(&discovery_id, idea_ids).await {
            Ok(record) => {
                pending.set(false);
                status.set(Some(format!(
                    "Promoted {promoted_count} selected idea candidate(s); selecting one member promotes its whole group."
                )));
                result.set(Some(record));
                // Promoted tickets publish SSE events, but refetch immediately
                // from the response so the new cards appear even if the stream
                // reconnects or lags.
                refetch_board(board, board_refresh);
            }
            Err(failure) => {
                pending.set(false);
                status.set(None);
                error.set(Some(failure));
            }
        }
    });
}

fn run_delete_prd_idea(
    discovery_id: String,
    idea_id: String,
    pending: RwSignal<bool>,
    status: RwSignal<Option<String>>,
    result: RwSignal<Option<PrdDiscoveryRecordDto>>,
    error: RwSignal<Option<MutationError>>,
) {
    spawn_local(async move {
        if pending.get_untracked() {
            return;
        }
        error.set(None);
        pending.set(true);
        status.set(Some("Deleting intent candidate…".to_string()));
        match delete_prd_idea(&discovery_id, &idea_id).await {
            Ok(record) => {
                pending.set(false);
                status.set(Some(
                    "Deleted intent candidate; it will not become an idea ticket.".to_string(),
                ));
                result.set(Some(record));
                // Deletion creates no ticket, so the board itself does not change.
            }
            Err(failure) => {
                pending.set(false);
                status.set(None);
                error.set(Some(failure));
            }
        }
    });
}

fn ticket_covered_idea_ids(ticket: &PrdDiscoveryTicketDto) -> Vec<String> {
    if ticket.idea_ids.is_empty() {
        vec![ticket.idea_id.clone()]
    } else {
        ticket.idea_ids.clone()
    }
}

fn prd_discovery_result_view(
    record: PrdDiscoveryRecordDto,
    pending: RwSignal<bool>,
    status: RwSignal<Option<String>>,
    result: RwSignal<Option<PrdDiscoveryRecordDto>>,
    error: RwSignal<Option<MutationError>>,
    board: RwSignal<BoardData>,
    board_refresh: Arc<BoardRefreshState>,
) -> impl IntoView {
    let discovery_id = record.discovery_id;
    let discovery_id_for_promote = discovery_id.clone();
    let verified = record.proof.as_ref().is_some_and(|proof| proof.verified);
    let proof_attr = if verified { "true" } else { "false" };
    let source_count = record.sources.len();
    let source_filenames: Vec<String> = record
        .sources
        .into_iter()
        .map(|source| source.filename)
        .collect();
    let intent_count = record.document_intents.len();
    let ideas = record.ideas;
    let idea_count = ideas.len();
    let groups = record.groups;
    let group_count = groups.len();
    let proof = record.proof;
    let theorems = proof
        .as_ref()
        .map(|proof| proof.theorems.clone())
        .unwrap_or_default();
    let proof_error = proof.as_ref().and_then(|proof| proof.error.clone());
    let lean_version = proof.as_ref().and_then(|proof| proof.lean_version.clone());
    let created_tickets = record.created_tickets;
    let created_ticket_count = created_tickets.len();
    let idea_group_by_id: HashMap<String, String> = groups
        .iter()
        .flat_map(|group| {
            group
                .idea_ids
                .iter()
                .map(move |idea_id| (idea_id.clone(), group.id.clone()))
        })
        .collect();
    let group_member_counts: HashMap<String, usize> = groups
        .iter()
        .map(|group| (group.id.clone(), group.idea_ids.len()))
        .collect();
    let mut promoted_by_idea: HashMap<String, PrdDiscoveryTicketDto> = HashMap::new();
    let mut ticket_by_group: HashMap<String, PrdDiscoveryTicketDto> = HashMap::new();
    for ticket in &created_tickets {
        let covered = ticket_covered_idea_ids(ticket);
        for idea_id in &covered {
            promoted_by_idea
                .entry(idea_id.clone())
                .or_insert_with(|| ticket.clone());
            if let Some(group_id) = idea_group_by_id.get(idea_id) {
                ticket_by_group
                    .entry(group_id.clone())
                    .or_insert_with(|| ticket.clone());
            }
        }
        if let Some(group_id) = &ticket.group_id {
            ticket_by_group
                .entry(group_id.clone())
                .or_insert_with(|| ticket.clone());
        }
    }
    let promoted_ticket_for_idea = |idea: &crate::dto::PrdDiscoveryIdeaDto| {
        if let Some(ticket) = promoted_by_idea.get(&idea.id) {
            return Some(ticket.clone());
        }
        let group_id = idea
            .group_id
            .clone()
            .or_else(|| idea_group_by_id.get(&idea.id).cloned())?;
        ticket_by_group.get(&group_id).cloned()
    };
    let promoted_count = ideas
        .iter()
        .filter(|idea| promoted_ticket_for_idea(idea).is_some())
        .count();
    let remaining_count = idea_count.saturating_sub(promoted_count);
    let promoted_group_count = groups
        .iter()
        .filter(|group| {
            ticket_by_group.contains_key(&group.id)
                || group
                    .idea_ids
                    .iter()
                    .any(|idea_id| promoted_by_idea.contains_key(idea_id))
        })
        .count();
    let manifest_idea_ids: Vec<String> = ideas.iter().map(|idea| idea.id.clone()).collect();
    let selected = RwSignal::new(HashSet::<String>::new());
    let board_refresh_for_promote = board_refresh;
    let group_rows = groups
        .iter()
        .map(|group| {
            let group_id_text = group.id.clone();
            let group_id_attr = group.id.clone();
            let title = group.title.clone();
            let member_count = group.idea_ids.len();
            let member_ids = group.idea_ids.join(", ");
            let intents_count = group.intents.len();
            let covers_count = group.covers.len();
            let work_order = group.work_order;
            let work_stage = group.work_stage.clone();
            let work_stage_attr = group.work_stage.clone();
            let work_rationale = group.work_rationale.clone();
            let promoted = ticket_by_group.contains_key(&group.id)
                || group
                    .idea_ids
                    .iter()
                    .any(|idea_id| promoted_by_idea.contains_key(idea_id));
            let promoted_attr = if promoted { "true" } else { "false" };
            let relation = format!(
                "{intents_count} intent(s), {covers_count} source reference(s): {member_ids}"
            );
            view! {
                <li
                    class="prd-discovery-group-item"
                    data-testid="prd-discovery-group"
                    data-group-id=group_id_attr
                    data-idea-count=member_count.to_string()
                    data-work-order=work_order.to_string()
                    data-promoted=promoted_attr
                    title=work_rationale
                >
                    {(work_order > 0).then(|| {
                        view! {
                            <span class="prd-discovery-candidate-rank">
                                {format!("#{work_order}")}
                            </span>
                        }
                    })}
                    <span class="prd-discovery-group-item-title">{title}</span>
                    <code class="prd-discovery-group-id">{group_id_text}</code>
                    <span
                        class="prd-discovery-group-members muted"
                        data-testid="prd-discovery-group-members"
                    >
                        {format!("{member_count} member idea(s)")}
                    </span>
                    <span class="prd-discovery-group-relation muted">
                        {relation}
                    </span>
                    {(!work_stage.is_empty()).then(|| {
                        view! {
                            <span
                                class="prd-discovery-candidate-stage"
                                data-stage=work_stage_attr
                            >
                                {work_stage}
                            </span>
                        }
                    })}
                    {promoted.then(|| {
                        view! {
                            <span
                                class="prd-discovery-candidate-badge"
                                data-testid="prd-discovery-group-promoted"
                            >
                                "Promoted"
                            </span>
                        }
                    })}
                </li>
            }
        })
        .collect::<Vec<_>>();
    let candidate_rows = ideas
        .iter()
        .map(|idea| {
            let id_text = idea.id.clone();
            let id_attr = idea.id.clone();
            let title = idea.title.clone();
            let intent = idea.intent.clone();
            let work_order = idea.work_order;
            let work_stage = idea.work_stage.clone();
            let work_rationale = idea.work_rationale.clone();
            let group_id = idea
                .group_id
                .clone()
                .or_else(|| idea_group_by_id.get(&idea.id).cloned());
            let group_attr = group_id.clone().unwrap_or_default();
            let group_member_count = group_id
                .as_ref()
                .and_then(|group_id| group_member_counts.get(group_id).copied());
            let promoted_ticket = promoted_ticket_for_idea(idea);
            let promoted = promoted_ticket.is_some();
            let promoted_attr = if promoted { "true" } else { "false" };
            let candidate_class = if promoted {
                "prd-discovery-candidate prd-discovery-candidate-promoted"
            } else {
                "prd-discovery-candidate"
            };
            let delete_label = format!("Delete intent {title}");
            let delete_idea_id_attr = idea.id.clone();
            let delete_idea_id_click = idea.id.clone();
            let delete_discovery_id = discovery_id.clone();
            let work_order_view = (work_order > 0 || !work_stage.is_empty()).then(|| {
                let rationale = work_rationale.clone();
                let stage_text = work_stage.clone();
                let stage_attr = work_stage;
                view! {
                    <span
                        class="prd-discovery-candidate-order"
                        data-testid="prd-discovery-candidate-order"
                        title=rationale
                    >
                        {(work_order > 0).then(|| {
                            view! {
                                <span
                                    class="prd-discovery-candidate-rank"
                                    data-testid="prd-discovery-candidate-rank"
                                >
                                    {format!("#{work_order}")}
                                </span>
                            }
                        })}
                        {(!stage_text.is_empty()).then(|| {
                            view! {
                                <span
                                    class="prd-discovery-candidate-stage"
                                    data-testid="prd-discovery-candidate-stage"
                                    data-stage=stage_attr
                                >
                                    {stage_text}
                                </span>
                            }
                        })}
                    </span>
                }
            });
            view! {
                <li
                    class=candidate_class
                    data-testid="prd-discovery-candidate"
                    data-idea-id=id_attr
                    data-promoted=promoted_attr
                    data-group-id=group_attr
                >
                    {work_order_view}
                    <span class="prd-discovery-candidate-title">{title}</span>
                    <code class="prd-discovery-candidate-id">{id_text}</code>
                    {group_id.map(|group_id| {
                        let group_title = match group_member_count {
                            Some(count) => {
                                format!("Promotion group {group_id} ({count} member ideas)")
                            }
                            None => format!("Promotion group {group_id}"),
                        };
                        let group_id_attr = group_id.clone();
                        view! {
                            <span
                                class="prd-discovery-candidate-badge prd-discovery-group-badge"
                                data-testid="prd-discovery-candidate-group"
                                data-group-id=group_id_attr
                                title=group_title
                            >
                                {group_id}
                            </span>
                        }
                    })}
                    {(!intent.is_empty()).then(|| {
                        view! {
                            <span class="prd-discovery-candidate-intent muted">
                                {intent}
                            </span>
                        }
                    })}
                    {promoted_ticket.map(|ticket| {
                        let ticket_id = ticket.id;
                        view! {
                            <span
                                class="prd-discovery-candidate-badge"
                                data-testid="prd-discovery-candidate-promoted"
                            >
                                "Promoted"
                            </span>
                            <code class="prd-discovery-ticket-id">{ticket_id}</code>
                        }
                    })}
                    {(!promoted).then(move || {
                        let discovery_id_for_click = delete_discovery_id.clone();
                        let idea_id_for_click = delete_idea_id_click.clone();
                        view! {
                            <button
                                type="button"
                                class="button prd-discovery-candidate-delete"
                                data-testid="prd-discovery-candidate-delete"
                                data-idea-id=delete_idea_id_attr
                                aria-label=delete_label
                                disabled=move || pending.get() || !verified
                                on:click=move |_| {
                                    if pending.get_untracked() || !verified {
                                        return;
                                    }
                                    run_delete_prd_idea(
                                        discovery_id_for_click.clone(),
                                        idea_id_for_click.clone(),
                                        pending,
                                        status,
                                        result,
                                        error,
                                    );
                                }
                            >
                                "Delete"
                            </button>
                        }
                    })}
                </li>
            }
        })
        .collect::<Vec<_>>();
    let manual_candidate_rows = ideas
        .iter()
        .map(|idea| {
            let id_text = idea.id.clone();
            let id_attr = idea.id.clone();
            let checkbox_id_attr = idea.id.clone();
            let checked_id = idea.id.clone();
            let disabled_id = idea.id.clone();
            let change_id = idea.id.clone();
            let title = idea.title.clone();
            let group_id = idea
                .group_id
                .clone()
                .or_else(|| idea_group_by_id.get(&idea.id).cloned());
            let group_attr = group_id.clone().unwrap_or_default();
            let promoted = promoted_ticket_for_idea(idea).is_some();
            let promoted_attr = if promoted { "true" } else { "false" };
            let candidate_class = if promoted {
                "prd-discovery-candidate prd-discovery-candidate-promoted"
            } else {
                "prd-discovery-candidate"
            };
            view! {
                <li
                    class=candidate_class
                    data-testid="prd-discovery-manual-candidate"
                    data-idea-id=id_attr
                    data-promoted=promoted_attr
                    data-group-id=group_attr
                >
                    <label class="prd-discovery-candidate-select">
                        <input
                            type="checkbox"
                            class="prd-discovery-candidate-checkbox"
                            data-testid="prd-discovery-candidate-checkbox"
                            data-idea-id=checkbox_id_attr
                            prop:checked=move || selected.with(|set| set.contains(&checked_id))
                            disabled=move || {
                                pending.get()
                                    || !verified
                                    || promoted
                                    || (!selected.with(|set| set.contains(&disabled_id))
                                        && selected
                                            .with(|set| set.len() >= PRD_PROMOTE_SELECTION_LIMIT))
                            }
                            on:change=move |event| {
                                let checked = event_target_checked(&event);
                                if !verified || pending.get_untracked() || promoted {
                                    return;
                                }
                                selected.update(|set| {
                                    if checked {
                                        if set.contains(&change_id)
                                            || set.len() >= PRD_PROMOTE_SELECTION_LIMIT
                                        {
                                            return;
                                        }
                                        set.insert(change_id.clone());
                                    } else {
                                        set.remove(&change_id);
                                    }
                                });
                            }
                        />
                        <span class="prd-discovery-candidate-title">{title}</span>
                    </label>
                    <code class="prd-discovery-candidate-id">{id_text}</code>
                    {group_id.map(|group_id| {
                        let group_id_attr = group_id.clone();
                        view! {
                            <span
                                class="prd-discovery-candidate-badge prd-discovery-group-badge"
                                data-testid="prd-discovery-manual-candidate-group"
                                data-group-id=group_id_attr
                            >
                                {group_id}
                            </span>
                        }
                    })}
                    {promoted.then(|| {
                        view! {
                            <span class="prd-discovery-candidate-badge">"Promoted"</span>
                        }
                    })}
                </li>
            }
        })
        .collect::<Vec<_>>();
    let created_ticket_rows = created_tickets
        .iter()
        .map(|ticket| {
            let ticket_id_attr = ticket.id.clone();
            let ticket_id_text = ticket.id.clone();
            let title = ticket.title.clone();
            let idea_ids = ticket_covered_idea_ids(ticket);
            let ticket_idea_count = idea_ids.len();
            let group_id = ticket.group_id.clone();
            let group_attr = group_id.clone().unwrap_or_default();
            let idea_ids_text = idea_ids.join(", ");
            view! {
                <li
                    class="prd-discovery-ticket"
                    data-testid="prd-discovery-ticket"
                    data-ticket-id=ticket_id_attr
                    data-group-id=group_attr
                    data-idea-count=ticket_idea_count.to_string()
                >
                    <span class="prd-discovery-ticket-title">{title}</span>
                    <code class="prd-discovery-ticket-id">{ticket_id_text}</code>
                    {group_id.map(|group_id| {
                        let group_id_attr = group_id.clone();
                        view! {
                            <span
                                class="prd-discovery-candidate-badge prd-discovery-group-badge"
                                data-testid="prd-discovery-ticket-group"
                                data-group-id=group_id_attr
                            >
                                {group_id}
                            </span>
                        }
                    })}
                    <span
                        class="prd-discovery-ticket-count muted"
                        data-testid="prd-discovery-ticket-idea-count"
                    >
                        {format!("{ticket_idea_count} idea(s)")}
                    </span>
                    <span class="prd-discovery-ticket-ideas muted">
                        {idea_ids_text}
                    </span>
                </li>
            }
        })
        .collect::<Vec<_>>();
    let auto_note = if verified {
        "Automatic promotion continues in evaluated work order in batches of up to 32 as earlier tickets finish; up to the configured active-ticket window is worked at a time and no selection is needed."
    } else {
        "Automatic promotion starts after the proof is verified."
    };
    let has_groups = !groups.is_empty();
    view! {
        <section
            class="prd-discovery-result"
            data-testid="prd-discovery-result"
            data-proof-verified=proof_attr
            aria-label="PRD discovery result"
        >
            <div class="prd-discovery-result-head">
                <h3 class="prd-discovery-result-title">"Discovery result"</h3>
                <span
                    class="prd-discovery-proof-state"
                    data-testid="prd-discovery-proof"
                    data-proof-verified=proof_attr
                >
                    {if verified { "Proof verified" } else { "Proof not verified" }}
                </span>
            </div>
            <p class="prd-discovery-meta muted">
                {format!("Discovery {discovery_id}")}
            </p>
            <dl class="prd-discovery-facts">
                <div>
                    <dt>"Sources"</dt>
                    <dd data-testid="prd-discovery-source-count">{source_count}</dd>
                </div>
                <div>
                    <dt>"Document intents"</dt>
                    <dd data-testid="prd-discovery-intent-count">{intent_count}</dd>
                </div>
                <div>
                    <dt>"Ideas"</dt>
                    <dd data-testid="prd-discovery-idea-count">{idea_count}</dd>
                </div>
                <div>
                    <dt>"Promotion groups"</dt>
                    <dd data-testid="prd-discovery-group-count">{group_count}</dd>
                </div>
                <div>
                    <dt>"Proof"</dt>
                    <dd>{if verified { "verified" } else { "not verified" }}</dd>
                </div>
            </dl>
            <div class="prd-discovery-group">
                <h4 class="prd-discovery-group-title">
                    {format!("Source documents ({source_count})")}
                </h4>
                <ul class="prd-discovery-list" data-testid="prd-discovery-sources">
                    {source_filenames
                        .into_iter()
                        .map(|filename| view! { <li>{filename}</li> })
                        .collect::<Vec<_>>()}
                </ul>
            </div>
            <div class="prd-discovery-group">
                <h4 class="prd-discovery-group-title">"Proof theorems"</h4>
                <ul
                    class="prd-discovery-list prd-discovery-theorems"
                    data-testid="prd-discovery-theorems"
                >
                    {theorems
                        .into_iter()
                        .map(|theorem| view! { <li><code>{theorem}</code></li> })
                        .collect::<Vec<_>>()}
                </ul>
                {proof_error.map(|error| {
                    view! { <p class="prd-discovery-proof-error">{error}</p> }
                })}
                {lean_version.map(|version| {
                    view! { <p class="prd-discovery-meta muted">{format!("Lean {version}")}</p> }
                })}
            </div>
            <div class="prd-discovery-group">
                <h4 class="prd-discovery-group-title">
                    {format!("Promotion groups ({group_count})")}
                </h4>
                {(!has_groups).then(|| {
                    view! {
                        <p
                            class="prd-discovery-meta muted"
                            data-testid="prd-discovery-groups-empty"
                        >
                            "No promotion groups are derived for this discovery; each idea is promoted individually."
                        </p>
                    }
                })}
                {has_groups.then(move || {
                    view! {
                        <ul class="prd-discovery-groups" data-testid="prd-discovery-groups">
                            {group_rows}
                        </ul>
                    }
                })}
            </div>
            <div class="prd-discovery-group prd-discovery-promote-group">
                <h4 class="prd-discovery-group-title">
                    {format!("Idea candidates ({idea_count})")}
                </h4>
                <div
                    class="prd-discovery-progress"
                    data-testid="prd-discovery-progress"
                    data-promoted=promoted_count.to_string()
                    data-total=idea_count.to_string()
                    data-remaining=remaining_count.to_string()
                >
                    <p
                        class="prd-discovery-progress-text"
                        data-testid="prd-discovery-progress-text"
                    >
                        {format!(
                            "Promoted {promoted_count} of {idea_count} candidates; {remaining_count} remaining."
                        )}
                    </p>
                    <p
                        class="prd-discovery-group-progress muted"
                        data-testid="prd-discovery-group-progress"
                    >
                        {format!(
                            "Promoted {promoted_group_count} of {group_count} promotion groups; grouped tickets carry all member ideas together."
                        )}
                    </p>
                    <p
                        class="prd-discovery-auto-note muted"
                        data-testid="prd-discovery-auto-note"
                    >
                        {auto_note}
                    </p>
                </div>
                <ul class="prd-discovery-candidates" data-testid="prd-discovery-candidates">
                    {candidate_rows}
                </ul>
                <details
                    class="prd-discovery-manual"
                    data-testid="prd-discovery-manual-override"
                >
                    <summary class="prd-discovery-manual-summary">
                        "Optional manual batch override (max 32)"
                    </summary>
                    <p class="prd-discovery-manual-note muted">
                        "Automatic promotion needs no selection. Use this override only to promote an explicit manual batch of up to 32 selected candidates; selecting one member promotes its whole promotion group."
                    </p>
                    <p
                        class="prd-discovery-selection-hint muted"
                        data-testid="prd-discovery-selection-hint"
                    >
                        {move || {
                            format!(
                                "Select candidates for the manual batch ({} selected, max {}) — selecting one member promotes its whole group",
                                selected.with(|set| set.len()),
                                PRD_PROMOTE_SELECTION_LIMIT,
                            )
                        }}
                    </p>
                    <ul
                        class="prd-discovery-candidates prd-discovery-manual-candidates"
                        data-testid="prd-discovery-manual-candidates"
                    >
                        {manual_candidate_rows}
                    </ul>
                    <div
                        class="prd-discovery-actions"
                        data-testid="prd-discovery-promote-actions"
                    >
                        <button
                            type="button"
                            class="button primary prd-discovery-promote"
                            data-testid="prd-discovery-promote"
                            disabled=move || {
                                pending.get()
                                    || !verified
                                    || idea_count == 0
                                    || selected.with(|set| set.is_empty())
                            }
                            on:click=move |_| {
                                if !verified {
                                    return;
                                }
                                let idea_ids: Vec<String> = manifest_idea_ids
                                    .iter()
                                    .filter(|idea_id| selected.with(|set| set.contains(*idea_id)))
                                    .cloned()
                                    .collect();
                                if idea_ids.is_empty() {
                                    return;
                                }
                                run_promote_prd_ideas(
                                    discovery_id_for_promote.clone(),
                                    idea_ids,
                                    pending,
                                    status,
                                    result,
                                    error,
                                    board,
                                    board_refresh_for_promote.clone(),
                                );
                            }
                        >
                            "Promote selected ideas"
                        </button>
                        {(!verified).then(|| {
                            view! {
                                <span class="prd-discovery-selection-hint muted">
                                    "Promotion is disabled until the proof is verified."
                                </span>
                            }
                        })}
                        {(verified && idea_count == 0).then(|| {
                            view! {
                                <span class="prd-discovery-selection-hint muted">
                                    "No idea candidates can be promoted yet."
                                </span>
                            }
                        })}
                    </div>
                </details>
            </div>
            <div class="prd-discovery-group">
                <h4 class="prd-discovery-group-title">
                    {format!("Created idea tickets ({created_ticket_count})")}
                </h4>
                <ul class="prd-discovery-tickets" data-testid="prd-discovery-tickets">
                    {created_ticket_rows}
                </ul>
            </div>
        </section>
    }
}

fn prd_discovery_error_view(error: MutationError) -> impl IntoView {
    let message = error.message.clone();
    let code = error.code.clone();
    let gate = error.gate.clone();
    let unmet = error.unmet_criteria.clone();
    view! {
        <div
            class="prd-discovery-error error-line"
            data-testid="prd-discovery-error"
            data-code=code
            role="alert"
        >
            <p class="prd-discovery-error-message">{message}</p>
            {gate.map(|gate| {
                view! {
                    <p class="prd-discovery-error-meta">
                        {format!("Gate: {gate}")}
                    </p>
                }
            })}
            {(!unmet.is_empty()).then(|| {
                view! {
                    <div class="prd-discovery-unmet">
                        <p class="prd-discovery-unmet-title">"Unmet criteria"</p>
                        <ul class="prd-discovery-unmet-list">
                            {unmet
                                .into_iter()
                                .map(|criterion| view! { <li>{criterion}</li> })
                                .collect::<Vec<_>>()}
                        </ul>
                    </div>
                }
            })}
        </div>
    }
}

// --- project creation progress -------------------------------------------------

/// User-facing copy for a server step code. Unknown codes fall back to the raw
/// code so a newly added server step is still visible before the UI maps it;
/// an empty code shows a generic bootstrapping label.
fn creation_step_label(step: &str) -> String {
    match step {
        "preparing" => "Preparing project folder and initializing git".to_string(),
        "openspec_init" => "Initializing OpenSpec workspace".to_string(),
        "opencode_init" => "Running OpenCode /init to generate AGENTS.md".to_string(),
        "role_agents" => "Installing role agent definitions".to_string(),
        "codegraph_setup" => "Configuring CodeGraph MCP server".to_string(),
        "oh_my_opencode_slim" => "Registering the oh-my-opencode-slim plugin".to_string(),
        "codegraph_index" => "Indexing the project with CodeGraph".to_string(),
        "finalizing" => "Binding project to the factory".to_string(),
        "" => "Bootstrapping project".to_string(),
        other => other.to_string(),
    }
}

/// Stable test id for a project switch control. Project names are already
/// path-safe ASCII (`[A-Za-z0-9._-]`), so appending the name keeps the id
/// readable and predictable for tests.
fn project_switch_testid(name: &str) -> String {
    format!("project-switch-{name}")
}

/// Empty-board copy that keeps the established "No tickets yet" phrase while
/// making clear the board is scoped to the active project's tickets only.
fn empty_board_hint(active_project_name: Option<&str>, project_bound: bool) -> String {
    let scope = match (active_project_name, project_bound) {
        (Some(name), _) => {
            format!("No tickets yet in {name}. This board only shows the active project's tickets.")
        }
        (None, true) => {
            "No tickets yet. This board only shows the active project's tickets.".to_string()
        }
        (None, false) => "No tickets yet. Create a project to start.".to_string(),
    };
    format!(
        "{scope} Create the first ticket from an OpenSpec change (its proposal starts it \
         in proposed) or as a raw idea."
    )
}

/// Whether the create-project controls must stay locked: a local create call
/// is in flight, or the server reports an active creation holding the binding
/// lock. A paused marker (`active == false`) leaves the form usable so the
/// operator can submit the same name again to resume.
fn project_creation_controls_locked(
    project_pending: RwSignal<bool>,
    board: RwSignal<BoardData>,
) -> bool {
    project_pending.get()
        || board
            .get()
            .project_creation
            .as_ref()
            .is_some_and(|progress| progress.active)
}

// --- actions ------------------------------------------------------------------

/// Runs one ticket mutation and updates the UI around it: on success the
/// error line clears, the board refetches, and an open drill-down refreshes
/// for `id`; on failure the error line shows the message. `fut` is built by
/// the caller — each action keeps its own server-function call (design D6).
fn run_action<T>(
    fut: impl Future<Output = Result<T, crate::dto::MutationError>> + 'static,
    board: RwSignal<BoardData>,
    board_refresh: Arc<BoardRefreshState>,
    detail: RwSignal<Option<TicketDetail>>,
    detail_refresh: Arc<DetailRefreshState>,
    message: RwSignal<Option<String>>,
) {
    spawn_local(async move {
        match fut.await {
            Ok(_) => {
                message.set(None);
                refetch_board(board, board_refresh);
                refresh_detail(detail, detail_refresh);
            }
            Err(error) => message.set(Some(error.to_string())),
        }
    });
}

#[allow(clippy::too_many_arguments)]
fn create_ticket_action(
    new_title: RwSignal<String>,
    new_change: RwSignal<String>,
    new_goal: RwSignal<String>,
    new_constraints: RwSignal<String>,
    new_acceptance: RwSignal<String>,
    board: RwSignal<BoardData>,
    board_refresh: Arc<BoardRefreshState>,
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
        // Guided intake (design D1): the goal is optional free text (blank ⇒
        // None); the textareas go through as raw multi-line text — the server
        // splits one entry per line and normalizes, so all-empty intake
        // stores as no intake at all.
        let goal = new_goal.get_untracked();
        let goal = if goal.trim().is_empty() {
            None
        } else {
            Some(goal)
        };
        let constraints = new_constraints.get_untracked();
        let acceptance = new_acceptance.get_untracked();
        match crate::app::fns::create_ticket(title, change_id, goal, constraints, acceptance).await
        {
            Ok(_) => {
                new_title.set(String::new());
                new_change.set(String::new());
                new_goal.set(String::new());
                new_constraints.set(String::new());
                new_acceptance.set(String::new());
                message.set(None);
                refetch_board(board, board_refresh);
            }
            Err(error) => message.set(Some(error.to_string())),
        }
    });
}

/// Creates a factory project by name (design D5/D7): the server creates the
/// folder on the projects volume, binds it as the active project, and returns
/// its absolute path. On success the form resets and hides, the board
/// refetches (the strip then shows the bound path), and the path seeds a
/// short success line; on failure the message shows near the form. The only
/// client-side check is non-empty — the server owns the name rules and its
/// messages are the truth.
#[allow(clippy::too_many_arguments)]
fn create_project_action(
    new_project_name: RwSignal<String>,
    project_pending: RwSignal<bool>,
    project_pending_name: RwSignal<Option<String>>,
    show_project_form: RwSignal<bool>,
    project_error: RwSignal<Option<String>>,
    project_notice: RwSignal<Option<String>>,
    board: RwSignal<BoardData>,
    board_refresh: Arc<BoardRefreshState>,
) {
    spawn_local(async move {
        // A create already running owns the form: the disabled button hides
        // this from the user, but a queued double click would race the same
        // name into `project_exists`.
        if project_pending.get_untracked() {
            return;
        }
        // The notice describes the previous create; a new attempt starts clean.
        project_notice.set(None);
        let name = new_project_name.get_untracked().trim().to_string();
        if name.is_empty() {
            project_error.set(Some("Enter a project name.".to_string()));
            return;
        }
        project_pending_name.set(Some(name.clone()));
        project_pending.set(true);
        let result = crate::app::fns::create_project(name).await;
        project_pending.set(false);
        project_pending_name.set(None);
        match result {
            Ok(project) => {
                new_project_name.set(String::new());
                show_project_form.set(false);
                project_error.set(None);
                project_notice.set(Some(format!("Project created at {}", project.path)));
                refetch_board(board, board_refresh);
            }
            Err(error) => {
                project_error.set(Some(error.to_string()));
                // Refetch too: an attempt can leave progress the server has
                // since cleared (or a paused pending folder to resume).
                refetch_board(board, board_refresh);
            }
        }
    });
}

/// Activates an existing project by name (design D6/D7): the server validates
/// the name, verifies the folder, bootstraps missing pieces, swaps the active
/// binding, and returns the project. On success the project form and errors
/// reset, the ticket form clears, the drill-down and transcript for the old
/// project's ticket close, their in-flight requests cannot reopen them, and the
/// board refetches so the columns converge on the newly active project's
/// stories. On failure the message shows near the project form.
#[allow(clippy::too_many_arguments)]
fn activate_project_action(
    name: String,
    project_switch_pending: RwSignal<bool>,
    new_project_name: RwSignal<String>,
    show_project_form: RwSignal<bool>,
    project_error: RwSignal<Option<String>>,
    project_notice: RwSignal<Option<String>>,
    new_title: RwSignal<String>,
    new_change: RwSignal<String>,
    new_goal: RwSignal<String>,
    new_constraints: RwSignal<String>,
    new_acceptance: RwSignal<String>,
    board: RwSignal<BoardData>,
    board_refresh: Arc<BoardRefreshState>,
    detail: RwSignal<Option<TicketDetail>>,
    detail_refresh: Arc<DetailRefreshState>,
    transcript_session: RwSignal<Option<String>>,
    transcript_ticket: RwSignal<Option<String>>,
    transcript: RwSignal<Option<TranscriptData>>,
    transcript_refresh: Arc<TranscriptRefreshState>,
    message: RwSignal<Option<String>>,
) {
    spawn_local(async move {
        if project_switch_pending.get_untracked() {
            return;
        }
        project_switch_pending.set(true);
        let result = crate::app::fns::activate_project(name).await;
        project_switch_pending.set(false);
        match result {
            Ok(_project) => {
                new_project_name.set(String::new());
                show_project_form.set(false);
                project_error.set(None);
                project_notice.set(None);
                new_title.set(String::new());
                new_change.set(String::new());
                new_goal.set(String::new());
                new_constraints.set(String::new());
                new_acceptance.set(String::new());
                message.set(None);
                // The open panes belonged to the old project's ticket: close
                // them, and invalidate in-flight opens/transcript reads so a
                // slow response cannot bring the old ticket back.
                detail_refresh.invalidate_open();
                detail.set(None);
                transcript_refresh.next_generation();
                transcript_session.set(None);
                transcript_ticket.set(None);
                transcript.set(None);
                refetch_board(board, board_refresh);
            }
            Err(error) => {
                project_error.set(Some(error.to_string()));
            }
        }
    });
}

/// Reveals or hides the create-project form in the bound state (the unbound
/// panel keeps it always visible). A fresh reveal starts clean: leftovers
/// from the previous attempt would read as feedback about the next one.
fn toggle_project_form(
    show_project_form: RwSignal<bool>,
    project_error: RwSignal<Option<String>>,
    project_notice: RwSignal<Option<String>>,
) {
    show_project_form.update(|open| *open = !*open);
    project_error.set(None);
    project_notice.set(None);
}

fn open_detail_action(
    id: String,
    detail: RwSignal<Option<TicketDetail>>,
    refresh: Arc<DetailRefreshState>,
    message: RwSignal<Option<String>>,
) {
    let generation = refresh.next_open_generation();
    spawn_local(async move {
        let result = crate::app::fns::get_ticket_detail(id).await;
        if !refresh.finish_open(generation) {
            return;
        }
        match result {
            Ok(data) => detail.set(Some(data)),
            Err(error) => message.set(Some(error.to_string())),
        };
        refresh_detail(detail, refresh);
    });
}

fn open_transcript_action(
    ticket_id: String,
    session_id: String,
    transcript_session: RwSignal<Option<String>>,
    transcript_ticket: RwSignal<Option<String>>,
    transcript: RwSignal<Option<TranscriptData>>,
    refresh: Arc<TranscriptRefreshState>,
) {
    let generation = refresh.next_generation();
    transcript_session.set(Some(session_id.clone()));
    transcript_ticket.set(Some(ticket_id.clone()));
    transcript.set(None);
    request_transcript_refresh(
        &ticket_id,
        &session_id,
        generation,
        transcript_session,
        transcript_ticket,
        transcript,
        refresh,
        true,
    );
}

// --- refetch helpers ------------------------------------------------------------

#[derive(Default)]
struct TranscriptRefreshState {
    state: Mutex<TranscriptRefreshStatus>,
}

#[derive(Default)]
struct TranscriptRefreshStatus {
    generation: u64,
    in_flight: Option<u64>,
    queued: Option<u64>,
}

impl TranscriptRefreshState {
    fn lock(&self) -> MutexGuard<'_, TranscriptRefreshStatus> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn generation(&self) -> u64 {
        self.lock().generation
    }

    fn next_generation(&self) -> u64 {
        let mut state = self.lock();
        let next = state.generation.wrapping_add(1);
        state.generation = next;
        state.queued = None;
        next
    }

    fn is_current(&self, generation: u64) -> bool {
        self.lock().generation == generation
    }

    fn begin(&self, generation: u64) -> bool {
        let mut state = self.lock();
        if state.generation != generation {
            return false;
        }
        if state.in_flight == Some(generation) {
            state.queued = Some(generation);
            return false;
        }
        state.in_flight = Some(generation);
        state.queued = None;
        true
    }

    /// Finish this request and reserve one coalesced follow-up, if any.
    fn finish(&self, generation: u64) -> bool {
        let mut state = self.lock();
        if state.in_flight != Some(generation) {
            return false;
        }
        state.in_flight = None;
        if state.generation == generation && state.queued == Some(generation) {
            state.queued = None;
            state.in_flight = Some(generation);
            return true;
        }
        if state.queued == Some(generation) {
            state.queued = None;
        }
        false
    }
}

/// Coalesces board refresh hints: at most one `get_board` request is in
/// flight, and any hint arriving meanwhile folds into one follow-up request
/// that fetches the latest state after the burst.
#[derive(Default)]
struct BoardRefreshState {
    state: Mutex<BoardRefreshStatus>,
}

#[derive(Default)]
struct BoardRefreshStatus {
    in_flight: bool,
    queued: bool,
}

impl BoardRefreshState {
    fn lock(&self) -> MutexGuard<'_, BoardRefreshStatus> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Start a request if none is in flight, or queue one follow-up hint.
    fn begin(&self) -> bool {
        let mut state = self.lock();
        if state.in_flight {
            state.queued = true;
            return false;
        }
        state.in_flight = true;
        state.queued = false;
        true
    }

    /// Finish this request and reserve one coalesced follow-up, if any.
    fn finish(&self) -> bool {
        let mut state = self.lock();
        if !state.in_flight {
            return false;
        }
        state.in_flight = false;
        if state.queued {
            state.queued = false;
            state.in_flight = true;
            true
        } else {
            false
        }
    }
}

/// Coalesces PRD discovery result refreshes: at most one GET is in flight, and
/// any board change arriving meanwhile folds into one follow-up fetch.
#[cfg(feature = "hydrate")]
#[derive(Default)]
struct PrdRefreshState {
    state: Mutex<PrdRefreshStatus>,
}

#[cfg(feature = "hydrate")]
#[derive(Default)]
struct PrdRefreshStatus {
    in_flight: bool,
    queued: bool,
}

#[cfg(feature = "hydrate")]
impl PrdRefreshState {
    fn lock(&self) -> MutexGuard<'_, PrdRefreshStatus> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn begin(&self) -> bool {
        let mut state = self.lock();
        if state.in_flight {
            state.queued = true;
            return false;
        }
        state.in_flight = true;
        state.queued = false;
        true
    }

    fn finish(&self) -> bool {
        let mut state = self.lock();
        if !state.in_flight {
            return false;
        }
        state.in_flight = false;
        if state.queued {
            state.queued = false;
            state.in_flight = true;
            true
        } else {
            false
        }
    }

    fn release(&self) {
        let mut state = self.lock();
        state.in_flight = false;
        state.queued = false;
    }
}

/// Coalesces refreshes of the open drill-down, and tracks the latest open
/// action so a slow open response cannot replace another ticket.
#[derive(Default)]
struct DetailRefreshState {
    state: Mutex<DetailRefreshStatus>,
}

#[derive(Default)]
struct DetailRefreshStatus {
    in_flight: bool,
    queued: bool,
    open_generation: u64,
    opening: bool,
}

impl DetailRefreshState {
    fn lock(&self) -> MutexGuard<'_, DetailRefreshStatus> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn begin(&self) -> bool {
        let mut state = self.lock();
        if state.in_flight {
            state.queued = true;
            return false;
        }
        state.in_flight = true;
        state.queued = false;
        true
    }

    /// Finish this request and reserve one coalesced follow-up, if any.
    fn finish(&self) -> bool {
        let mut state = self.lock();
        if !state.in_flight {
            return false;
        }
        state.in_flight = false;
        if state.queued {
            state.queued = false;
            state.in_flight = true;
            true
        } else {
            false
        }
    }

    /// Drop the in-flight/queued reservation when the drawer was closed before
    /// the coalesced follow-up could start.
    fn cancel(&self) {
        let mut state = self.lock();
        state.in_flight = false;
        state.queued = false;
    }

    fn next_open_generation(&self) -> u64 {
        let mut state = self.lock();
        let next = state.open_generation.wrapping_add(1);
        state.open_generation = next;
        state.opening = true;
        next
    }

    fn invalidate_open(&self) {
        let mut state = self.lock();
        state.open_generation = state.open_generation.wrapping_add(1);
        state.opening = false;
    }

    fn finish_open(&self, generation: u64) -> bool {
        let mut state = self.lock();
        if state.open_generation != generation {
            return false;
        }
        state.opening = false;
        true
    }

    fn refresh_generation(&self) -> Option<u64> {
        let state = self.lock();
        (!state.opening).then_some(state.open_generation)
    }

    fn is_open_current(&self, generation: u64) -> bool {
        self.lock().open_generation == generation
    }
}

/// Whether a board SSE event must refresh an open drill-down (and the
/// board). Every event except a transcript delta can change ticket detail
/// sections (verification plan, preflight, browser verification, audit
/// records), so the open drill-down refetches the complete detail on it.
#[cfg_attr(not(feature = "hydrate"), allow(dead_code))]
fn board_event_refreshes_detail(event: &crate::dto::BoardEvent) -> bool {
    !matches!(event, crate::dto::BoardEvent::TranscriptUpdated { .. })
}

/// Subscribe to the board's SSE stream. Client-only: the `hydrate` feature
/// implies wasm; the SSR build compiles this to a no-op (Effect::new's body
/// would never run on the server anyway, but the web-sys types do not exist
/// there).
#[cfg(feature = "hydrate")]
#[allow(clippy::too_many_arguments)]
fn connect_events(
    board: RwSignal<BoardData>,
    board_refresh: Arc<BoardRefreshState>,
    detail: RwSignal<Option<TicketDetail>>,
    detail_refresh: Arc<DetailRefreshState>,
    transcript_session: RwSignal<Option<String>>,
    transcript_ticket: RwSignal<Option<String>>,
    transcript: RwSignal<Option<TranscriptData>>,
    refresh: Arc<TranscriptRefreshState>,
) {
    use wasm_bindgen::prelude::*;

    use crate::dto::BoardEvent;

    // Passive polling while the open transcript has live work (design D3):
    // shell output has no per-line SSE event, so only a periodic read picks
    // it up; the read is the same passive transcript GET as the SSE refresh.
    const TRANSCRIPT_POLL_MS: i32 = 750;
    // Project creation progress is derived from markers on disk, with no SSE
    // event per step. Poll more slowly while idle to discover other clients.
    const PROJECT_PROGRESS_POLL_MS: i32 = 1000;
    const PROJECT_IDLE_POLL_TICKS: u8 = 5;

    Effect::new(move |_| {
        let Ok(source) = web_sys::EventSource::new(crate::EVENTS_PATH) else {
            return;
        };
        // Events published before (or during) hydration are not replayed by
        // the stream, so every (re)connect starts with a board refetch — the
        // page then converges on the server's state whatever it missed.
        let open_board_refresh = board_refresh.clone();
        let open_detail_refresh = detail_refresh.clone();
        let on_open = Closure::<dyn FnMut()>::new(move || {
            refetch_board(board, open_board_refresh.clone());
            // A reconnect can have missed state changes: bring an open
            // drill-down up to date with the same refetch.
            refresh_detail(detail, open_detail_refresh.clone());
        });
        source.set_onopen(Some(on_open.as_ref().unchecked_ref()));
        // Page-lifetime callback: the browser owns it, so the Rust side must
        // not drop it while it can still be invoked.
        on_open.forget();
        let event_refresh = refresh.clone();
        let event_board_refresh = board_refresh.clone();
        let event_detail_refresh = detail_refresh.clone();
        let handler = Closure::<dyn FnMut(web_sys::MessageEvent)>::new(
            move |event: web_sys::MessageEvent| {
                let Some(data) = event.data().as_string() else {
                    return;
                };
                let Ok(parsed) = serde_json::from_str::<BoardEvent>(&data) else {
                    return;
                };
                let refreshes_detail = board_event_refreshes_detail(&parsed);
                match parsed {
                    BoardEvent::TranscriptUpdated {
                        ticket_id,
                        session_id,
                    } => {
                        if transcript_session.get_untracked().as_deref()
                            == Some(session_id.as_str())
                        {
                            refetch_transcript(
                                &ticket_id,
                                &session_id,
                                transcript_session,
                                transcript_ticket,
                                transcript,
                                event_refresh.clone(),
                            );
                        }
                    }
                    // Every other event (including Refresh) refreshes the board
                    // and, when one is open, the drill-down.
                    _ if refreshes_detail => {
                        refetch_board(board, event_board_refresh.clone());
                        refresh_detail(detail, event_detail_refresh.clone());
                    }
                    _ => {}
                }
            },
        );
        source.set_onmessage(Some(handler.as_ref().unchecked_ref()));
        // Page-lifetime callback: the EventSource owns it from the JS side, so
        // the Rust side must not drop it while it can still be invoked.
        handler.forget();
        let poll_refresh = refresh.clone();
        let poll = Closure::<dyn FnMut()>::new(move || {
            let Some(session_id) = transcript_session.get_untracked() else {
                return;
            };
            let Some(ticket_id) = transcript_ticket.get_untracked() else {
                return;
            };
            let live = transcript
                .get_untracked()
                .is_some_and(|data| data.live || data.generating);
            if live {
                refetch_transcript(
                    &ticket_id,
                    &session_id,
                    transcript_session,
                    transcript_ticket,
                    transcript,
                    poll_refresh.clone(),
                );
            }
        });
        let interval_id = web_sys::window().and_then(|window| {
            window
                .set_interval_with_callback_and_timeout_and_arguments_0(
                    poll.as_ref().unchecked_ref(),
                    TRANSCRIPT_POLL_MS,
                )
                .ok()
        });
        poll.forget();
        let mut idle_ticks = 0;
        let poll_board_refresh = board_refresh.clone();
        let board_poll = Closure::<dyn FnMut()>::new(move || {
            let progress = board.get_untracked().project_creation.is_some();
            idle_ticks += 1;
            if progress || idle_ticks >= PROJECT_IDLE_POLL_TICKS {
                idle_ticks = 0;
                refetch_board(board, poll_board_refresh.clone());
            }
        });
        let project_interval_id = web_sys::window().and_then(|window| {
            window
                .set_interval_with_callback_and_timeout_and_arguments_0(
                    board_poll.as_ref().unchecked_ref(),
                    PROJECT_PROGRESS_POLL_MS,
                )
                .ok()
        });
        board_poll.forget();
        on_cleanup(move || {
            source.close();
            if let Some(window) = web_sys::window() {
                if let Some(interval_id) = interval_id {
                    window.clear_interval_with_handle(interval_id);
                }
                if let Some(project_interval_id) = project_interval_id {
                    window.clear_interval_with_handle(project_interval_id);
                }
            }
        });
    });
}

#[cfg(not(feature = "hydrate"))]
#[allow(clippy::too_many_arguments)]
fn connect_events(
    _board: RwSignal<BoardData>,
    _board_refresh: Arc<BoardRefreshState>,
    _detail: RwSignal<Option<TicketDetail>>,
    _detail_refresh: Arc<DetailRefreshState>,
    _transcript_session: RwSignal<Option<String>>,
    _transcript_ticket: RwSignal<Option<String>>,
    _transcript: RwSignal<Option<TranscriptData>>,
    _refresh: Arc<TranscriptRefreshState>,
) {
}

/// Observe the board's active project and clear both panes (plus invalidate
/// their in-flight open/refresh requests) whenever it changes. The initial
/// render seeds the observed value so hydration does not clear anything until
/// an actual project switch arrives.
#[cfg(feature = "hydrate")]
#[allow(clippy::too_many_arguments)]
fn watch_board_project(
    board: RwSignal<BoardData>,
    detail: RwSignal<Option<TicketDetail>>,
    detail_refresh: Arc<DetailRefreshState>,
    transcript_session: RwSignal<Option<String>>,
    transcript_ticket: RwSignal<Option<String>>,
    transcript: RwSignal<Option<TranscriptData>>,
    transcript_refresh: Arc<TranscriptRefreshState>,
) {
    let observed = Arc::new(Mutex::new(board.get_untracked().project));
    Effect::new(move |_| {
        let current = board.get().project;
        let changed = {
            let mut previous = observed
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if *previous == current {
                false
            } else {
                *previous = current;
                true
            }
        };
        if !changed {
            return;
        }
        detail_refresh.invalidate_open();
        detail.set(None);
        transcript_refresh.next_generation();
        transcript_session.set(None);
        transcript_ticket.set(None);
        transcript.set(None);
    });
}

fn refetch_board(board: RwSignal<BoardData>, refresh: Arc<BoardRefreshState>) {
    if !refresh.begin() {
        return;
    }
    spawn_local(async move {
        loop {
            match crate::app::fns::get_board().await {
                Ok(data) => board.set(data),
                Err(error) => tracing::warn!("board refetch failed: {error}"),
            }
            if !refresh.finish() {
                break;
            }
        }
    });
}

/// Watch board refetches after SSE ticket events and refresh a visible verified
/// PRD discovery result so automatic promotion progress advances live. The
/// result signal is read untracked so applying a fetched record does not
/// re-trigger this effect.
#[cfg(feature = "hydrate")]
fn watch_prd_discovery(
    board: RwSignal<BoardData>,
    result: RwSignal<Option<PrdDiscoveryRecordDto>>,
) {
    let refresh = Arc::new(PrdRefreshState::default());
    Effect::new(move |_| {
        let _ = board.get();
        let Some(record) = result.get_untracked() else {
            return;
        };
        if !record.proof.as_ref().is_some_and(|proof| proof.verified) {
            return;
        }
        if refresh.begin() {
            refresh_prd_discovery(result, refresh.clone());
        }
    });
}

/// Decide whether a fetched PRD discovery record should replace the current
/// displayed record. Identical responses are skipped so ordinary board
/// refreshes do not rebuild the result view and clear manual selection or
/// collapse disclosure state when nothing was promoted.
#[cfg_attr(not(feature = "hydrate"), allow(dead_code))]
fn should_apply_prd_refresh(
    current: Option<&PrdDiscoveryRecordDto>,
    updated: &PrdDiscoveryRecordDto,
    discovery_id: &str,
) -> bool {
    let Some(current) = current else {
        return false;
    };
    current.discovery_id == discovery_id
        && updated.created_tickets.len() >= current.created_tickets.len()
        && current != updated
}

#[cfg(feature = "hydrate")]
fn refresh_prd_discovery(
    result: RwSignal<Option<PrdDiscoveryRecordDto>>,
    refresh: Arc<PrdRefreshState>,
) {
    spawn_local(async move {
        loop {
            let Some(record) = result.get_untracked() else {
                refresh.release();
                break;
            };
            if !record.proof.as_ref().is_some_and(|proof| proof.verified) {
                refresh.release();
                break;
            }
            let discovery_id = record.discovery_id;
            match fetch_prd_discovery(&discovery_id).await {
                Ok(updated) => {
                    let current = result.get_untracked();
                    if should_apply_prd_refresh(current.as_ref(), &updated, &discovery_id) {
                        result.set(Some(updated));
                    }
                }
                Err(error) => {
                    tracing::warn!("PRD discovery refresh failed: {error}");
                }
            }
            if !refresh.finish() {
                break;
            }
        }
    });
}

/// SSR twin: the live PRD progress refresh is client-only.
#[cfg(not(feature = "hydrate"))]
fn watch_prd_discovery(
    _board: RwSignal<BoardData>,
    _result: RwSignal<Option<PrdDiscoveryRecordDto>>,
) {
}

#[cfg_attr(not(feature = "hydrate"), allow(dead_code))]
fn refetch_transcript(
    ticket_id: &str,
    session_id: &str,
    transcript_session: RwSignal<Option<String>>,
    transcript_ticket: RwSignal<Option<String>>,
    transcript: RwSignal<Option<TranscriptData>>,
    refresh: Arc<TranscriptRefreshState>,
) {
    request_transcript_refresh(
        ticket_id,
        session_id,
        refresh.generation(),
        transcript_session,
        transcript_ticket,
        transcript,
        refresh,
        false,
    );
}

#[allow(clippy::too_many_arguments)]
fn request_transcript_refresh(
    ticket_id: &str,
    session_id: &str,
    generation: u64,
    transcript_session: RwSignal<Option<String>>,
    transcript_ticket: RwSignal<Option<String>>,
    transcript: RwSignal<Option<TranscriptData>>,
    refresh: Arc<TranscriptRefreshState>,
    show_error: bool,
) {
    if !refresh.is_current(generation)
        || transcript_session.get_untracked().as_deref() != Some(session_id)
        || transcript_ticket.get_untracked().as_deref() != Some(ticket_id)
    {
        return;
    }
    if !refresh.begin(generation) {
        return;
    }

    let ticket_id = ticket_id.to_string();
    let session_id = session_id.to_string();
    spawn_local(async move {
        let mut show_error = show_error;
        loop {
            let result =
                crate::app::fns::get_transcript(ticket_id.clone(), session_id.clone()).await;
            if refresh.is_current(generation)
                && transcript_session.get_untracked().as_deref() == Some(session_id.as_str())
                && transcript_ticket.get_untracked().as_deref() == Some(ticket_id.as_str())
            {
                match result {
                    Ok(data) => transcript.set(Some(data)),
                    Err(error) if show_error && transcript.get_untracked().is_none() => {
                        transcript.set(Some(TranscriptData {
                            session_id: session_id.clone(),
                            messages: Vec::new(),
                            generating: false,
                            live: false,
                            error: Some(error.to_string()),
                        }));
                    }
                    Err(error) => tracing::warn!("transcript refetch failed: {error}"),
                }
            }
            show_error = false;
            if !refresh.finish(generation) {
                break;
            }
        }
    });
}

fn refresh_detail(detail: RwSignal<Option<TicketDetail>>, refresh: Arc<DetailRefreshState>) {
    // Only refresh a pane the user actually has open: live hints and card-level
    // actions (advance, resume, stop) must not pop the drill-down open over the
    // board — the card itself already reflects the new state.
    let Some(ticket_id) = detail.get_untracked().map(|data| data.id) else {
        return;
    };
    if refresh.refresh_generation().is_none() {
        return;
    }
    if !refresh.begin() {
        return;
    }
    spawn_local(async move {
        let mut ticket_id = ticket_id;
        loop {
            let Some(generation) = refresh.refresh_generation() else {
                refresh.cancel();
                break;
            };
            let requested = ticket_id;
            let result = crate::app::fns::get_ticket_detail(requested.clone()).await;
            // A response belongs to both the ticket and the open generation.
            let still_open = refresh.is_open_current(generation)
                && detail
                    .get_untracked()
                    .is_some_and(|data| data.id == requested);
            if still_open {
                match result {
                    Ok(data) => detail.set(Some(data)),
                    // Gone (or anything else): close the panel only when it
                    // still shows the requested ticket; the board shows state.
                    Err(_) => detail.set(None),
                }
            }
            if !refresh.finish() {
                break;
            }
            // A queued hint follows up against whatever drill-down is open now;
            // if it closed meanwhile, stop and clear the gate.
            let Some(next_id) = detail.get_untracked().map(|data| data.id) else {
                refresh.cancel();
                break;
            };
            ticket_id = next_id;
        }
    });
}

// --- view pieces ----------------------------------------------------------------

fn column_label(column: &str) -> String {
    match column {
        "ux_researcher" => return "UX Researcher".to_string(),
        "product_designer" => return "Product Designer".to_string(),
        "frontend_engineer" => return "Frontend Engineer".to_string(),
        "data_engineer" => return "Data Engineer".to_string(),
        "ai_ml_engineer" => return "AI/ML Engineer".to_string(),
        "platform_engineer" => return "Platform Engineer".to_string(),
        "security_engineer" => return "Security Engineer".to_string(),
        "technical_writer" => return "Technical Writer".to_string(),
        "devops_release_engineer" => return "DevOps / Release Engineer".to_string(),
        "site_reliability_engineer" => return "Site Reliability Engineer".to_string(),
        "support_engineer" => return "Support Engineer".to_string(),
        "privacy_compliance_engineer" => return "Privacy & Compliance Engineer".to_string(),
        _ => {}
    }
    let mut chars = column.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

/// The next lifecycle column after `status`, if the ticket can still flow.
/// `blocked` and `done` have no successor.
fn next_column(status: &str) -> Option<&'static str> {
    let index = PIPELINE.iter().position(|column| *column == status)?;
    PIPELINE.get(index + 1).copied()
}

fn card_view(
    ticket: TicketSummary,
    board: RwSignal<BoardData>,
    board_refresh: Arc<BoardRefreshState>,
    detail: RwSignal<Option<TicketDetail>>,
    detail_refresh: Arc<DetailRefreshState>,
    message: RwSignal<Option<String>>,
) -> impl IntoView {
    let tid = ticket.id.clone();
    let work_order = ticket.work_order;
    let blocked = ticket.blocked.clone();
    let next = next_column(&ticket.status);
    let blocked_board_refresh = board_refresh.clone();
    let blocked_detail_refresh = detail_refresh.clone();
    let next_board_refresh = board_refresh;
    let next_detail_refresh = detail_refresh.clone();
    let open_detail_refresh = detail_refresh;

    // Blocked cards carry resume/stop actions (the spec's human escape hatch).
    let blocked_view = blocked.map({
        let tid = tid.clone();
        move |blocked| {
            let resume_id = tid.clone();
            let stop_id = tid.clone();
            let resume_board_refresh = blocked_board_refresh.clone();
            let resume_detail_refresh = blocked_detail_refresh.clone();
            let stop_board_refresh = blocked_board_refresh;
            let stop_detail_refresh = blocked_detail_refresh;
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
                                crate::app::fns::resume_ticket(resume_id.clone()),
                                board,
                                resume_board_refresh.clone(),
                                detail,
                                resume_detail_refresh.clone(),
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
                                crate::app::fns::stop_sessions(stop_id.clone()),
                                board,
                                stop_board_refresh.clone(),
                                detail,
                                stop_detail_refresh.clone(),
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
                            crate::app::fns::advance_ticket(tid.clone(), to.to_string()),
                            board,
                            next_board_refresh.clone(),
                            detail,
                            next_detail_refresh.clone(),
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
            on:click=move |_| {
                open_detail_action(tid.clone(), detail, open_detail_refresh.clone(), message)
            }
        >
            <div class="card-title">{ticket.title.clone()}</div>
            <div class="card-meta">
                {work_order.map(|rank| {
                    view! {
                        <span
                            class="chip card-work-order"
                            data-testid="card-work-order"
                            title=format!("Execution order #{rank}")
                        >
                            {format!("#{rank}")}
                        </span>
                    }
                })}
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

/// The "Definition of Ready failed" drill-down section: the latest refused
/// readiness evaluation with every unmet criterion and when it was decided, so
/// a ticket waiting in ready explains exactly what must change.
fn definition_of_ready_refusal_view(refusal: GateRefusalDto) -> impl IntoView {
    let GateRefusalDto {
        gate,
        unmet_criteria,
        decided_by,
        at,
    } = refusal;
    let gate_label = match gate.as_str() {
        "" | "definition_of_ready" => "Definition of Ready".to_string(),
        "proposal" => "Proposal gate".to_string(),
        "definition_of_done" => "Definition of Done".to_string(),
        other => other.to_string(),
    };
    let criteria: Vec<_> = unmet_criteria
        .into_iter()
        .map(|criterion| view! { <li class="dor-refusal-criterion">{criterion}</li> })
        .collect();
    view! {
        <section class="detail-section dor-refusal">
            <h3>{format!("{gate_label} failed")}</h3>
            <p class="muted dor-refusal-meta">
                "Decided by "{decided_by}" at "{at}
            </p>
            <ul class="sessions dor-refusal-criteria">{criteria}</ul>
        </section>
    }
}

/// One recorded suite in the "Test results" section: the suite label, its
/// explicit execution status and honest verdict, the summary, evidence paths,
/// output reference, and residual risk when recorded.
fn suite_row(label: &'static str, suite: SuiteResultDto) -> impl IntoView {
    let SuiteResultDto {
        passed,
        summary,
        output_ref,
        status,
        evidence,
        residual_risk,
        browser_engine,
        browser_runner_evidence,
    } = suite;
    let normalized_status = if status.trim().is_empty() {
        "unspecified".to_string()
    } else {
        status
    };
    let (verdict_class, verdict) = match normalized_status.as_str() {
        "executed" => {
            if passed {
                ("chip", "pass")
            } else {
                ("chip warn", "fail")
            }
        }
        "inapplicable" => ("chip warn", "inapplicable"),
        "not_run" => ("chip warn", "not_run"),
        "manual" => ("chip warn", "manual"),
        _ => ("chip warn", "unspecified"),
    };
    let evidence_view = (!evidence.is_empty()).then(|| {
        let rows: Vec<_> = evidence
            .into_iter()
            .map(|path| view! { <li>{path}</li> })
            .collect();
        view! {
            <div class="suite-evidence">
                <span class="muted">"Evidence: "</span>
                <ul class="suite-evidence-list">{rows}</ul>
            </div>
        }
    });
    let residual_view = residual_risk.map(|risk| {
        view! {
            <div class="suite-residual-risk">
                <strong>"Residual risk: "</strong>
                {risk}
            </div>
        }
    });
    let output_ref_view = output_ref
        .map(|output| view! { <span class="muted suite-output-ref">" — "{output}</span> });
    let browser_view = (browser_engine.is_some() || browser_runner_evidence.is_some()).then(|| {
        view! {
            <div class="suite-browser-evidence muted">
                {browser_engine
                    .map(|engine| {
                        view! { <span class="suite-browser-engine">{format!("Browser engine: {engine}")}</span> }
                    })}
                {browser_runner_evidence
                    .map(|path| {
                        view! { <span class="suite-browser-runner">{format!("Browser runner evidence: {path}")}</span> }
                    })}
            </div>
        }
    });
    let status_class = format!("chip suite-status suite-status-{normalized_status}");
    let data_status = normalized_status.clone();
    view! {
        <li class="suite-row" data-status=data_status>
            <span class="chip">{label}</span>
            " "
            <span class=status_class>{normalized_status}</span>
            " "
            <span class=verdict_class>{verdict}</span>
            " "
            <span>{summary}</span>
            {output_ref_view}
            {evidence_view}
            {residual_view}
            {browser_view}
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
        host_e2e,
        e2e,
        residual_risk,
    } = results;
    let rows: Vec<_> = [
        ("unit", unit),
        ("integration", integration),
        ("host E2E", host_e2e),
        ("browser E2E", e2e),
    ]
    .into_iter()
    .filter_map(|(label, suite)| suite.map(|suite| suite_row(label, suite)))
    .collect();
    let no_rows = rows.is_empty();
    let residual = residual_risk.map(|risk| {
        view! {
            <p class="test-results-residual-risk">
                <strong>"Residual risk: "</strong>
                {risk}
            </p>
        }
    });
    view! {
        <section class="detail-section">
            <h3>"Test results"</h3>
            <ul class="sessions">
                {rows}
            </ul>
            {no_rows.then(|| view! { <p class="muted">"No suite results recorded."</p> })}
            {residual}
        </section>
    }
}

/// One planned suite row in the verification-plan section.
fn planned_suite_row(label: &'static str, suite: PlannedSuiteDto) -> impl IntoView {
    let PlannedSuiteDto {
        command,
        runnable,
        evidence,
        test_paths,
    } = suite;
    let runnable_class = if runnable { "chip" } else { "chip warn" };
    let runnable_label = if runnable { "runnable" } else { "not runnable" };
    let paths = test_paths.join(", ");
    let evidence_view = (!evidence.trim().is_empty()).then(|| {
        view! { <div class="muted plan-evidence">"Evidence: "{evidence}</div> }
    });
    let paths_view = (!test_paths.is_empty()).then(|| {
        view! { <div class="muted plan-test-paths">"Test paths: "{paths}</div> }
    });
    view! {
        <li class="plan-suite" data-runnable=runnable.to_string()>
            <span class="chip">{label}</span>
            " "
            <span class=runnable_class>{runnable_label}</span>
            " "
            <code class="plan-command">{command}</code>
            {evidence_view}
            {paths_view}
        </li>
    }
}

/// Compact verification-plan section: planned suite commands, runnability,
/// capability evidence, repository test paths, and the environment summary.
fn verification_plan_view(plan: VerificationPlanDto) -> impl IntoView {
    let VerificationPlanDto {
        browser_facing,
        unit,
        integration,
        host_e2e,
        e2e,
        environment,
    } = plan;
    let rows: Vec<_> = [
        ("unit", unit),
        ("integration", integration),
        ("host E2E", host_e2e),
        ("browser E2E", e2e),
    ]
    .into_iter()
    .filter_map(|(label, suite)| suite.map(|suite| planned_suite_row(label, suite)))
    .collect();
    let no_rows = rows.is_empty();
    let browser_facing_badge = browser_facing.map(|facing| {
        let label = if facing {
            "browser-facing"
        } else {
            "non-browser"
        };
        let class = if facing { "chip" } else { "chip muted" };
        view! { <p class="plan-browser-facing"><span class=class>{label}</span></p> }
    });
    let environment_view = (!environment.trim().is_empty()).then(|| {
        view! { <p class="muted plan-environment">"Environment: "{environment}</p> }
    });
    view! {
        <section class="detail-section verification-plan">
            <h3>"Verification plan"</h3>
            {browser_facing_badge}
            {environment_view}
            <ul class="sessions plan-suites">{rows}</ul>
            {no_rows.then(|| view! { <p class="muted">"No planned suites recorded."</p> })}
        </section>
    }
}

/// Compact post-Done lifecycle section: completion state, archive/spec sync,
/// commit/branch, cleaned artifacts, guidance update, and any failure reason.
fn lifecycle_view(report: LifecycleDto) -> impl IntoView {
    let LifecycleDto {
        change_id,
        completed,
        archived,
        archive_path,
        specs_synced,
        committed,
        commit_sha,
        branch,
        cleaned,
        guidance_updated,
        codegraph_updated,
        proofs_verified,
        error,
        at,
    } = report;
    let status_class = if completed { "chip" } else { "chip warn" };
    let status_label = if completed { "completed" } else { "failed" };
    let archive_detail = format!(
        "{}{}",
        if archived { "yes" } else { "no" },
        archive_path
            .map(|path| format!(" ({path})"))
            .unwrap_or_default()
    );
    let specs_detail = if specs_synced.is_empty() {
        "none".to_string()
    } else {
        specs_synced.join(", ")
    };
    let commit_detail = format!(
        "{}{}{}",
        if committed { "yes" } else { "no" },
        commit_sha.map(|sha| format!(" {sha}")).unwrap_or_default(),
        branch
            .map(|branch| format!(" on {branch}"))
            .unwrap_or_default()
    );
    let cleaned_detail = if cleaned.is_empty() {
        "nothing".to_string()
    } else {
        cleaned.join(", ")
    };
    let guidance_label = if guidance_updated { "yes" } else { "no" };
    let codegraph_label = if codegraph_updated { "yes" } else { "no" };
    let proofs_detail = if proofs_verified.is_empty() {
        "none".to_string()
    } else {
        proofs_verified.join(", ")
    };
    let error_view = error.map(|reason| {
        view! { <p class="lifecycle-error chip warn">"Lifecycle error: "{reason}</p> }
    });
    view! {
        <section class="detail-section lifecycle">
            <h3>"Project lifecycle"</h3>
            <div class="lifecycle-head">
                <span class=status_class>{status_label}</span>
                " "
                <span class="chip">{change_id}</span>
                " "
                <span class="muted lifecycle-timestamp">{at}</span>
            </div>
            <ul class="sessions lifecycle-details">
                <li>"Archived: "{archive_detail}</li>
                <li>"Specs synced: "{specs_detail}</li>
                <li>"Lean proofs verified: "{proofs_detail}</li>
                <li>"CodeGraph updated: "{codegraph_label}</li>
                <li>"Committed: "{commit_detail}</li>
                <li>"Cleaned: "{cleaned_detail}</li>
                <li>"Guidance updated: "{guidance_label}</li>
            </ul>
            {error_view}
        </section>
    }
}

/// One bound artifact row in an intent-proof claim: kind, project-relative
/// path, and the SHA-256 digest computed from the actual file at
/// verification time.
fn proof_artifact_row(artifact: ProofArtifactDto) -> impl IntoView {
    view! {
        <li>
            <span class="chip">{artifact.kind}</span>
            " "
            <span>{artifact.path}</span>
            " "
            <span class="muted">{artifact.sha256}</span>
        </li>
    }
}

/// One verified claim: its id, outcome, theorem name, statement, required
/// suites, and bound artifact digests.
fn intent_claim_row(claim: IntentClaimDto) -> impl IntoView {
    let suites = claim.required_suites.join(", ");
    let artifacts: Vec<_> = claim
        .artifacts
        .into_iter()
        .map(proof_artifact_row)
        .collect();
    view! {
        <li>
            <div>
                <span class="chip">"claim"</span>
                " "
                <strong>{claim.id}</strong>
                " — "
                {claim.outcome_id}
            </div>
            <div>
                <code>{claim.theorem}</code>
                " "
                <span class="muted">{claim.statement}</span>
            </div>
            <div class="muted">"Required suites: "{suites}</div>
            <ul class="sessions">{artifacts}</ul>
        </li>
    }
}

/// The "Intent proof" section of the drill-down: what the Lean verifier
/// checked and what the Definition-of-done gate consumed. Shows the verified
/// status, change id, bound proposal digest, Lean version, each claim's
/// theorem/artifacts/required suites, and the failure reason when it did not
/// verify.
fn intent_proof_view(proof: IntentProofDto) -> impl IntoView {
    let IntentProofDto {
        verified,
        change_id,
        claims,
        proposal_sha256,
        error,
        lean_version,
        output,
        proof_kind,
    } = proof;
    let (verdict_class, verdict) = if verified {
        ("chip", "verified")
    } else {
        ("chip warn", "failed")
    };
    let proof_label = if proof_kind == "evidence_binding" || proof_kind.trim().is_empty() {
        "evidence-binding proof (manifest metadata, artifact digests, and suite records only — not a behavioral proof)"
            .to_string()
    } else {
        format!("{proof_kind} proof")
    };
    let claim_rows: Vec<_> = claims.into_iter().map(intent_claim_row).collect();
    let no_claims = claim_rows.is_empty();
    let error_line = error.map(|error| view! { <p class="error-line">{error}</p> });
    let proposal = proposal_sha256
        .map(|digest| view! { <div class="muted">"Proposal SHA-256: "{digest}</div> });
    let lean = lean_version.map(|version| view! { <div class="muted">"Lean: "{version}</div> });
    let output_details = output.map(|output| {
        view! {
            <details class="doc-details">
                <summary>"Lean output"</summary>
                <pre class="doc">{output}</pre>
            </details>
        }
    });
    view! {
        <section class="detail-section">
            <h3>"Intent proof"</h3>
            <p>
                <span class=verdict_class>{verdict}</span>
                " "
                <span class="muted">{change_id}</span>
            </p>
            <p class="muted proof-kind" data-proof-kind="evidence_binding">{proof_label}</p>
            {error_line}
            {proposal}
            {lean}
            {(!no_claims).then(|| view! { <ul class="sessions">{claim_rows}</ul> })}
            {no_claims.then(|| view! { <p class="muted">"No claims recorded."</p> })}
            {output_details}
        </section>
    }
}

/// User-facing label for an attestation status slug.
fn attestation_status_label(status: &str) -> &str {
    match status {
        "applied" => "applied",
        "not_applicable" => "not applicable",
        "waived" => "waived",
        "missing" => "missing attestation",
        other => other,
    }
}

/// User-facing label for an omission reason slug. Legacy `over_budget`
/// records render safely as an unknown omission.
fn omission_reason_label(reason: &str) -> &str {
    match reason {
        "duplicate_subsumed" => "duplicate/subsumed",
        "over_budget" | "unknown" => "unknown",
        other => other,
    }
}

/// User-facing label for a verifier QA adherence status slug.
fn qa_status_label(status: &str) -> &str {
    match status {
        "pass" => "passed",
        "fail" => "failed",
        "missing" => "missing",
        other => other,
    }
}

/// A step audit's task or selection model line with its effort level. When
/// the model is absent the explicit missing text (not recorded, or selection
/// not run) renders muted instead of dropping the line.
fn audit_model_line(
    label: &'static str,
    model: Option<String>,
    effort: Option<String>,
    missing_text: &'static str,
) -> AnyView {
    let value: AnyView = match model {
        Some(model) => {
            let trimmed = model.trim().to_string();
            let (model_ref, derived_effort) = parse_session_model(&trimmed);
            let effort = effort
                .filter(|effort| !effort.trim().is_empty())
                .unwrap_or(derived_effort);
            let title = format!("{model_ref} (effort {effort})");
            let effort_label = format!("effort: {effort}");
            view! {
                <span class="audit-model" title=title>
                    <span class="audit-model-ref">{model_ref}</span>
                    <span class="audit-effort">{effort_label}</span>
                </span>
            }
            .into_any()
        }
        None => view! {
            <span class="muted audit-model-unknown">{missing_text}</span>
        }
        .into_any(),
    };
    view! {
        <div class="audit-model-line">
            <span class="audit-label">{format!("{label}:")}</span>
            {value}
        </div>
    }
    .into_any()
}

/// One kept bestpractices piece. New compact-report records render the piece
/// with its accepted applied/waived compact attestation when present and no
/// per-piece missing flag; legacy records keep applied/waived attestations
/// safely and never render per-piece missing flags.
fn kept_piece_row(
    piece: KeptPieceInfo,
    compact: Option<CompactAttestationInfo>,
    legacy: bool,
) -> impl IntoView {
    let KeptPieceInfo {
        id,
        document_id,
        chars,
        attestation,
    } = piece;
    let (status, detail) = if let Some(compact) = compact {
        (compact.status, compact.detail)
    } else if legacy && attestation.status != "missing" {
        (attestation.status.clone(), attestation.evidence.clone())
    } else {
        (String::new(), None)
    };
    let has_status = !status.is_empty();
    let status_class = format!("chip audit-attestation audit-attestation-{status}");
    let status_label = attestation_status_label(&status).to_string();
    view! {
        <li class="audit-piece audit-kept-piece" data-attestation-status=if has_status { status.clone() } else { String::new() }>
            <code class="audit-piece-id">{id}</code>
            {(!document_id.is_empty())
                .then(|| view! { <span class="muted audit-doc">{document_id}</span> })}
            <span class="muted audit-chars">{format!("{chars} chars")}</span>
            {has_status.then(|| view! { <span class=status_class>{status_label}</span> })}
            {detail
                .map(|evidence| {
                    view! { <span class="audit-attestation-detail">{evidence}</span> }
                })}
        </li>
    }
    .into_any()
}

/// One accepted compact best-practices attestation line.
fn compact_attestation_row(attestation: CompactAttestationInfo) -> impl IntoView {
    let status_label = attestation_status_label(&attestation.status).to_string();
    let class = format!(
        "chip audit-attestation audit-attestation-{}",
        attestation.status
    );
    view! {
        <li class="audit-piece audit-compact-attestation">
            <code class="audit-piece-id">{attestation.piece_id}</code>
            <span class=class>{status_label}</span>
            {attestation
                .detail
                .map(|detail| {
                    view! { <span class="audit-attestation-detail">{detail}</span> }
                })}
        </li>
    }
}

/// One rejected compact attestation warning.
fn compact_warning_row(warning: AttestationWarningInfo) -> impl IntoView {
    let kind = warning.kind.clone();
    let kind_label = match kind.as_str() {
        "unknown_id" => "unknown piece id",
        "duplicate_id" => "duplicate piece id",
        "malformed" => "malformed line",
        "over_limit" => "over the eight-line cap",
        other => other,
    }
    .to_string();
    view! {
        <li class="audit-warning" data-warning-kind=kind>
            <span class="chip warn">{kind_label}</span>
            {warning
                .piece_id
                .map(|id| view! { <code class="audit-piece-id">{id}</code> })}
            <span>{warning.message}</span>
            {warning.line.map(|line| view! { <code class="audit-warning-line">{line}</code> })}
        </li>
    }
}

/// One omitted bestpractices piece with its omission reason.
fn omitted_piece_row(piece: OmittedPieceInfo) -> impl IntoView {
    let OmittedPieceInfo {
        id,
        document_id,
        chars,
        reason,
    } = piece;
    let reason_label = omission_reason_label(&reason).to_string();
    let data_reason = if reason == "over_budget" {
        "unknown".to_string()
    } else {
        reason
    };
    let title = data_reason.clone();
    view! {
        <li class="audit-piece audit-omitted-piece" data-reason=data_reason>
            <code class="audit-piece-id">{id}</code>
            {document_id
                .map(|document_id| {
                    view! { <span class="muted audit-doc">{document_id}</span> }
                })}
            {chars
                .map(|chars| {
                    view! { <span class="muted audit-chars">{format!("{chars} chars")}</span> }
                })}
            <span class="chip audit-omission-reason" title=title>{reason_label}</span>
        </li>
    }
}

/// The verifier's QA adherence result, or its missing flag.
fn qa_adherence_view(qa: QaAdherenceInfo) -> impl IntoView {
    let QaAdherenceInfo { status, detail } = qa;
    let label = qa_status_label(&status).to_string();
    let class = match status.as_str() {
        "pass" => "chip audit-qa-status audit-qa-pass",
        "fail" => "chip warn audit-qa-status audit-qa-fail",
        _ => "chip warn audit-qa-status audit-qa-missing",
    };
    view! {
        <div class=format!("audit-qa audit-qa-{status}")>
            <span class="audit-label">"QA adherence:"</span>
            <span class=class>{label}</span>
            {detail
                .map(|detail| view! { <span class="audit-qa-detail">{detail}</span> })}
        </div>
    }
}

/// One recorded role step's bestpractices audit card: role/outcome, models
/// and effort, project memory state/version/path, selected documents, kept
/// pieces with attestations (and missing flags), omitted pieces with reasons,
/// kept characters, and verifier QA.
fn best_practices_audit_record(audit: BestPracticesAuditInfo) -> impl IntoView {
    let BestPracticesAuditInfo {
        role,
        outcome,
        needed,
        needfulness_reason,
        task_model,
        task_effort,
        selection_model,
        selection_effort,
        bundle_fingerprint,
        bundle_manifest,
        memory_version,
        memory_path,
        memory_reused,
        memory_rebuilt,
        base_memory_path,
        base_memory_reused,
        base_memory_rebuilt,
        role_memory_path,
        role_memory_reused,
        role_memory_rebuilt,
        compact_attestations,
        compact_attestation_warnings,
        compact_report_missing,
        selected_documents,
        requested_pieces,
        kept_pieces,
        omitted_pieces,
        total_chars,
        selection_ran,
        selection_skipped_reason,
        failure_stage,
        qa_adherence,
        timestamp,
        ..
    } = audit;
    let is_compact_record = bundle_fingerprint.is_some()
        || bundle_manifest.is_some()
        || base_memory_path.is_some()
        || role_memory_path.is_some()
        || compact_report_missing
        || !compact_attestations.is_empty()
        || !compact_attestation_warnings.is_empty();
    let legacy = !is_compact_record;
    let compact_by_piece: std::collections::HashMap<String, CompactAttestationInfo> =
        compact_attestations
            .iter()
            .cloned()
            .map(|attestation| (attestation.piece_id.clone(), attestation))
            .collect();
    let no_selected = selected_documents.is_empty();
    let selected_rows: Vec<_> = selected_documents
        .into_iter()
        .map(|document| view! { <li><code>{document}</code></li> })
        .collect();
    let requested_details = (!requested_pieces.is_empty()).then(|| {
        let rows: Vec<_> = requested_pieces
            .into_iter()
            .map(|piece| view! { <li><code>{piece}</code></li> })
            .collect();
        view! {
            <details class="doc-details audit-requested">
                <summary>"Requested pieces"</summary>
                <ul class="audit-list">{rows}</ul>
            </details>
        }
    });
    let no_kept = kept_pieces.is_empty();
    let kept_rows: Vec<_> = kept_pieces
        .into_iter()
        .map(|piece| {
            let compact = compact_by_piece.get(&piece.id).cloned();
            kept_piece_row(piece, compact, legacy)
        })
        .collect();
    let compact_rows: Vec<_> = compact_attestations
        .into_iter()
        .map(compact_attestation_row)
        .collect();
    let compact_warning_rows: Vec<_> = compact_attestation_warnings
        .into_iter()
        .map(compact_warning_row)
        .collect();
    let no_omitted = omitted_pieces.is_empty();
    let omitted_rows: Vec<_> = omitted_pieces.into_iter().map(omitted_piece_row).collect();
    let legacy_selection_line = legacy.then(|| {
        let missing = if selection_ran {
            "Selection model not recorded"
        } else if memory_reused {
            "Selection reused from project memory"
        } else {
            "Selection not run"
        };
        audit_model_line(
            "Selection model",
            selection_model,
            selection_effort,
            missing,
        )
    });
    let memory_state = if memory_reused {
        Some("reused")
    } else if memory_rebuilt {
        Some("rebuilt")
    } else {
        None
    };
    let legacy_memory_line = (legacy
        && (memory_state.is_some() || memory_version.is_some() || memory_path.is_some()))
    .then(|| {
        let state = memory_state.unwrap_or("not recorded");
        let version = memory_version
            .clone()
            .unwrap_or_else(|| "not recorded".to_string());
        let path = memory_path
            .clone()
            .unwrap_or_else(|| "not recorded".to_string());
        view! {
            <div class="audit-meta audit-memory">
                {format!("Project memory: {state} (version {version}, {path})")}
            </div>
        }
    });
    let bundle_line = (bundle_fingerprint.is_some() || bundle_manifest.is_some()).then(|| {
        view! {
            <div class="audit-meta audit-bundle">
                {format!(
                    "Bundle: manifest {} (fingerprint {})",
                    bundle_manifest.as_deref().unwrap_or("not recorded"),
                    bundle_fingerprint.as_deref().unwrap_or("not recorded")
                )}
            </div>
        }
    });
    let memory_flags = |reused: bool, rebuilt: bool, path: Option<String>| -> String {
        let state = if reused {
            "reused"
        } else if rebuilt {
            "rebuilt"
        } else {
            "not recorded"
        };
        format!(
            "{state} ({})",
            path.unwrap_or_else(|| "path not recorded".to_string())
        )
    };
    let base_line =
        (base_memory_path.is_some() || base_memory_reused || base_memory_rebuilt).then(|| {
            view! {
                <div class="audit-meta audit-base-memory">
                    {format!(
                        "Base memory: {}",
                        memory_flags(base_memory_reused, base_memory_rebuilt, base_memory_path)
                    )}
                </div>
            }
        });
    let role_line =
        (role_memory_path.is_some() || role_memory_reused || role_memory_rebuilt).then(|| {
            view! {
                <div class="audit-meta audit-role-memory">
                    {format!(
                        "Role memory: {}",
                        memory_flags(role_memory_reused, role_memory_rebuilt, role_memory_path)
                    )}
                </div>
            }
        });
    let memory_skip = selection_skipped_reason
        .map(|reason| view! { <div class="audit-meta audit-memory-skip">"Memory application skipped: "{reason}</div> });
    let failure = failure_stage.map(|stage| {
        view! { <div class="audit-meta audit-failure-stage">"Failure stage: "{stage}</div> }
    });
    let needfulness = match needed {
        Some(true) => Some(
            view! {
                <div class="audit-meta audit-needfulness">"Needed for this role"</div>
            }
            .into_any(),
        ),
        Some(false) => Some(
            view! {
                <div class="audit-meta audit-needfulness">
                    "Not needed"
                    {needfulness_reason
                        .map(|reason| {
                            view! { <span class="audit-needfulness-reason">{format!(": {reason}")}</span> }
                        })}
                </div>
            }
            .into_any(),
        ),
        None => None,
    };
    let qa_row = qa_adherence.map(qa_adherence_view);
    let outcome_class = format!("chip audit-outcome audit-outcome-{outcome}");
    view! {
        <article class="audit-record">
            <div class="audit-record-head">
                <span class="chip audit-role">{role}</span>
                <span class=outcome_class>{outcome}</span>
                {memory_reused
                    .then(|| view! { <span class="chip audit-memory-reused">"memory reused"</span> })}
                {memory_rebuilt
                    .then(|| view! { <span class="chip audit-memory-rebuilt">"memory rebuilt"</span> })}
                {compact_report_missing
                    .then(|| {
                        view! {
                            <span class="chip warn audit-missing-report-flag">"missing compact compliance report"</span>
                        }
                    })}
                <span class="muted audit-timestamp">{timestamp}</span>
            </div>
            <div class="audit-models">
                {audit_model_line(
                    "Task model",
                    task_model,
                    task_effort,
                    "Task model not recorded",
                )}
                {legacy_selection_line}
            </div>
            {bundle_line}
            {legacy_memory_line}
            {base_line}
            {role_line}
            {memory_skip}
            {legacy.then(|| view! {
                <div class="audit-selected">
                    <span class="audit-label">"Selected documents:"</span>
                    {(!no_selected)
                        .then(|| {
                            view! {
                                <ul class="audit-list audit-selected-documents">{selected_rows}</ul>
                            }
                        })}
                    {no_selected
                        .then(|| view! { <span class="muted audit-selected-empty">"none"</span> })}
                </div>
            })}
            {requested_details}
            <div class="audit-group">
                <span class="audit-label">"Kept pieces:"</span>
                {(!no_kept)
                    .then(|| view! { <ul class="audit-list audit-kept-pieces">{kept_rows}</ul> })}
                {no_kept.then(|| view! { <span class="muted audit-kept-empty">"none"</span> })}
            </div>
            {(!compact_rows.is_empty()).then(|| view! {
                <div class="audit-group audit-compact-attestations">
                    <span class="audit-label">"Accepted compact attestations:"</span>
                    <ul class="audit-list">{compact_rows}</ul>
                </div>
            })}
            {(!compact_warning_rows.is_empty()).then(|| view! {
                <div class="audit-group audit-attestation-warnings">
                    <span class="audit-label">"Attestation warnings:"</span>
                    <ul class="audit-list">{compact_warning_rows}</ul>
                </div>
            })}
            <div class="audit-group">
                <span class="audit-label">"Omitted pieces:"</span>
                {(!no_omitted)
                    .then(|| {
                        view! {
                            <ul class="audit-list audit-omitted-pieces">{omitted_rows}</ul>
                        }
                    })}
                {no_omitted
                    .then(|| view! { <span class="muted audit-omitted-empty">"none"</span> })}
            </div>
            <div class="audit-meta audit-chars-total">
                {format!("Kept characters: {total_chars}")}
            </div>
            {failure}
            {needfulness}
            {qa_row}
        </article>
    }
}

/// The "Best practices audit" drill-down section: every recorded role step
/// in event order, or the explicit empty state when the ticket has none.
fn best_practices_audit_view(audits: Vec<BestPracticesAuditInfo>) -> impl IntoView {
    let empty = audits.is_empty();
    let records: Vec<_> = audits
        .into_iter()
        .map(best_practices_audit_record)
        .collect();
    view! {
        <section class="detail-section best-practices-audit">
            <h3>"Best practices audit"</h3>
            {empty
                .then(|| {
                    view! {
                        <p class="muted audit-empty">
                            "No bestpractices audit records exist."
                        </p>
                    }
                })}
            {(!empty)
                .then(|| view! { <div class="audit-records">{records}</div> })}
        </section>
    }
}

/// Canonical environment preflight summary and blockers in the drill-down.
fn environment_preflight_view(preflight: EnvironmentPreflightDto) -> impl IntoView {
    let EnvironmentPreflightDto {
        schema,
        environment,
        tools,
        missing_required,
    } = preflight;
    let tool_rows: Vec<_> = tools
        .into_iter()
        .map(|tool| {
            let state = if tool.available {
                "available"
            } else {
                "unavailable"
            };
            let class = if tool.available { "chip" } else { "chip warn" };
            let detail = tool
                .version
                .clone()
                .or(tool.probe_output.clone())
                .unwrap_or_default();
            view! {
                <li class="preflight-tool" data-available=tool.available.to_string()>
                    <code>{tool.name}</code>
                    " "
                    <span class=class>{state}</span>
                    " "
                    <span class="muted">{format!("probe: {}", tool.probe_command)}</span>
                    {tool
                        .exit_code
                        .map(|code| view! { <span class="muted">{format!(" exit {code}")}</span> })}
                    {(!detail.trim().is_empty())
                        .then(|| view! { <span class="muted">{format!(" — {detail}")}</span> })}
                    {tool
                        .path
                        .map(|path| view! { <span class="muted">{format!(" ({path})")}</span> })}
                </li>
            }
        })
        .collect();
    let missing_view = (!missing_required.is_empty()).then(|| {
        view! {
            <p class="chip warn preflight-blockers">
                {format!("Missing required executables: {}", missing_required.join(", "))}
            </p>
        }
    });
    view! {
        <section class="detail-section environment-preflight">
            <h3>"Environment preflight"</h3>
            <p class="muted">{format!("Schema {schema} — {environment}")}</p>
            {missing_view}
            <ul class="sessions preflight-tools">{tool_rows}</ul>
        </section>
    }
}

/// Whether the ticket is browser-facing for the drill-down: the verification
/// plan's declaration when present, otherwise the ticket's dashboard-facing
/// flag (matching `Ticket::is_browser_facing`).
fn ticket_browser_facing(plan: Option<&VerificationPlanDto>, dashboard_facing: bool) -> bool {
    plan.and_then(|plan| plan.browser_facing)
        .unwrap_or(dashboard_facing)
}

/// Browser-facing verification state: executed browser E2E, recorded human
/// sign-off/waiver, or outstanding manual smoke.
#[allow(clippy::unit_arg)] // the empty Leptos fragment view is a unit-shaped view
fn browser_verification_view(
    browser_facing: bool,
    e2e_passed: bool,
    verification: Option<BrowserVerificationDto>,
) -> AnyView {
    if !browser_facing {
        return view! { <></> }.into_any();
    }
    if let Some(verification) = verification {
        let label = match verification.status.as_str() {
            "manual_smoke_passed" => "manual smoke passed",
            "waived" => "waived",
            other => other,
        }
        .to_string();
        let evidence = verification
            .evidence_path
            .clone()
            .map(|path| format!("Evidence: {path}"))
            .or_else(|| {
                verification
                    .waiver_reason
                    .clone()
                    .map(|reason| format!("Waiver reason: {reason}"))
            });
        return view! {
            <section class="detail-section browser-verification" data-state=verification.status.clone()>
                <h3>"Browser verification"</h3>
                <p><span class="chip">{label}</span> " by " {verification.actor.clone()} " at " {verification.recorded_at.clone()}</p>
                <p>{verification.summary.clone()}</p>
                {evidence.map(|detail| view! { <p class="muted">{detail}</p> })}
            </section>
        }
        .into_any();
    }
    if e2e_passed {
        return view! {
            <section class="detail-section browser-verification" data-state="executed_browser_e2e">
                <h3>"Browser verification"</h3>
                <p><span class="chip">"executed browser E2E passed"</span></p>
            </section>
        }
        .into_any();
    }
    view! {
        <section class="detail-section browser-verification" data-state="outstanding_manual_smoke">
            <h3>"Browser verification"</h3>
            <p class="chip warn">"outstanding manual smoke — not satisfied"</p>
        </section>
    }
    .into_any()
}

/// Resolve the blocked ticket's summarized missing-tool list, falling back to
/// the legacy single request as one planned item.
fn host_tool_items(blocked: &BlockedInfo) -> Vec<HostToolInstallItemInfo> {
    if !blocked.host_tools.is_empty() {
        blocked.host_tools.clone()
    } else if let Some(request) = blocked.host_tool.as_ref() {
        vec![HostToolInstallItemInfo {
            tool: request.tool.clone(),
            plan: Some(request.clone()),
            manual_guidance: None,
        }]
    } else {
        Vec::new()
    }
}

/// Mirrors `unicron_core::HostToolInstallItem::is_manual`: an item without a
/// plan or with explicit manual guidance needs a manual host install.
fn host_tool_item_is_manual(item: &HostToolInstallItemInfo) -> bool {
    item.manual_guidance.is_some() || item.plan.is_none()
}

fn host_tool_list_view(items: Vec<HostToolInstallItemInfo>) -> AnyView {
    view! {
        <ul class="host-tool-list">
            {items
                .into_iter()
                .map(|item| {
                    let manual = host_tool_item_is_manual(&item);
                    let plan = item.plan.clone();
                    let manual_guidance = item.manual_guidance.clone();
                    view! {
                        <li class="host-tool-item" data-testid="host-tool-item">
                            <p class="host-tool-name"><strong>{item.tool.clone()}</strong></p>
                            {plan.map(|plan| {
                                view! {
                                    <dl class="host-tool-details">
                                        <dt>"Package manager"</dt>
                                        <dd>{plan.package_manager.clone()}</dd>
                                        <dt>"Packages"</dt>
                                        <dd>{plan.packages.join(", ")}</dd>
                                        <dt>"Install command"</dt>
                                        <dd><code>{plan.install_command.clone()}</code></dd>
                                    </dl>
                                    {plan.reason.clone().map(|reason| {
                                        view! { <p class="muted host-tool-reason">{reason}</p> }
                                    })}
                                }
                            })}
                            {manual_guidance
                                .or_else(|| {
                                    manual.then(|| {
                                        "Install this tool manually on the host.".to_string()
                                    })
                                })
                                .map(|guidance| {
                                    view! {
                                        <p
                                            class="host-tool-manual-guidance"
                                            data-testid="host-tool-manual-guidance"
                                        >
                                            {guidance}
                                        </p>
                                    }
                                })}
                        </li>
                    }
                })
                .collect::<Vec<_>>()}
        </ul>
    }
    .into_any()
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::unit_arg)] // the empty Leptos fragment view is a unit-shaped view
fn host_tool_install_view(
    blocked: &BlockedInfo,
    host_tool_id: String,
    board: RwSignal<BoardData>,
    board_refresh: Arc<BoardRefreshState>,
    detail: RwSignal<Option<TicketDetail>>,
    detail_refresh: Arc<DetailRefreshState>,
    message: RwSignal<Option<String>>,
) -> AnyView {
    let items = host_tool_items(blocked);
    if items.is_empty() {
        return view! { <></> }.into_any();
    }
    let has_planned = items.iter().any(|item| !host_tool_item_is_manual(item));
    let has_manual = items.iter().any(host_tool_item_is_manual);
    let sudo_required = items.iter().any(|item| {
        !host_tool_item_is_manual(item) && item.plan.as_ref().is_some_and(|plan| plan.sudo_required)
    });
    let manual_only_note = has_manual && !has_planned;
    let list = host_tool_list_view(items);
    let sudo_password = RwSignal::new(String::new());
    let sudo_fields = sudo_required.then(|| {
        view! {
            <div class="host-tool-sudo-fields">
                <label class="intake-label" for="host-tool-sudo-password">
                    "Sudo password (used only for this install; never stored)"
                </label>
                <input
                    id="host-tool-sudo-password"
                    class="input host-tool-sudo"
                    type="password"
                    autocomplete="off"
                    data-testid="host-tool-sudo-password"
                    bind:value=sudo_password
                />
            </div>
        }
    });
    let approve = has_planned.then(|| {
        let host_tool_id = host_tool_id.clone();
        let host_tool_board_refresh = board_refresh.clone();
        let host_tool_detail_refresh = detail_refresh.clone();
        view! {
            <div class="card-actions">
                <button
                    class="button primary"
                    data-testid="approve-host-tool"
                    on:click=move |_| {
                        let password = sudo_password.get_untracked();
                        let password = (!password.is_empty()).then_some(password);
                        sudo_password.set(String::new());
                        run_action(
                            crate::app::fns::approve_host_tool_install(
                                host_tool_id.clone(),
                                password,
                            ),
                            board,
                            host_tool_board_refresh.clone(),
                            detail,
                            host_tool_detail_refresh.clone(),
                            message,
                        );
                    }
                >
                    "Approve installation"
                </button>
            </div>
        }
    });
    view! {
        <div class="host-tool-install" data-testid="host-tool-install">
            <p>
                <strong>"Permission requested to install missing host tools on the host"</strong>
            </p>
            {list}
            {sudo_fields}
            {approve}
            {manual_only_note.then(|| {
                view! {
                    <p class="host-tool-manual-note muted">
                        "No automatic install plan is available: install the missing tools \
                         manually on the host, then Resume the ticket."
                    </p>
                }
            })}
        </div>
    }
    .into_any()
}

/// Side-by-side changed-file diff state for the drill-down section.
#[derive(Clone, Copy)]
struct ChangedFilesState {
    changes: RwSignal<Option<TicketChangesDto>>,
    loading: RwSignal<bool>,
    changes_error: RwSignal<Option<String>>,
    selected_path: RwSignal<Option<String>>,
    diff: RwSignal<Option<FileDiffDto>>,
    diff_loading: RwSignal<bool>,
    diff_error: RwSignal<Option<String>>,
}

impl ChangedFilesState {
    fn new() -> Self {
        Self {
            changes: RwSignal::new(None::<TicketChangesDto>),
            loading: RwSignal::new(false),
            changes_error: RwSignal::new(None::<String>),
            selected_path: RwSignal::new(None::<String>),
            diff: RwSignal::new(None::<FileDiffDto>),
            diff_loading: RwSignal::new(false),
            diff_error: RwSignal::new(None::<String>),
        }
    }
}

/// The drill-down "Changed files" section. SSR renders the header, empty
/// state, and load control; after hydration the button fetches the changed
/// file list and selecting a file loads its bounded unified diff.
fn changed_files_section(ticket_id: String) -> AnyView {
    changed_files_panel(ticket_id, ChangedFilesState::new())
}

fn changed_files_panel(ticket_id: String, state: ChangedFilesState) -> AnyView {
    let load_ticket = ticket_id.clone();
    let body_ticket = ticket_id;
    view! {
        <section class="detail-section changed-files-section">
            <h3>"Changed files"</h3>
            <div class="changed-files" data-testid="changed-files">
                <div class="changed-files-controls">
                    <button
                        type="button"
                        class="button changed-files-load"
                        data-testid="changed-files-load"
                        disabled=move || state.loading.get()
                        on:click=move |_| load_changed_files(load_ticket.clone(), state)
                    >
                        {move || {
                            if state.loading.get() {
                                "Loading...".to_string()
                            } else if state.changes.get().is_some() {
                                "Refresh changed files".to_string()
                            } else {
                                "Load changed files".to_string()
                            }
                        }}
                    </button>
                </div>
                <div class="changed-files-body" aria-live="polite">
                    {move || render_changed_files_body(body_ticket.clone(), state)}
                </div>
            </div>
        </section>
    }
    .into_any()
}

fn load_changed_files(ticket_id: String, state: ChangedFilesState) {
    spawn_local(async move {
        if state.loading.get_untracked() {
            return;
        }
        state.loading.set(true);
        state.changes_error.set(None);
        match crate::app::fns::get_ticket_changes(ticket_id).await {
            Ok(changes) => {
                state.changes.set(Some(changes));
                state.selected_path.set(None);
                state.diff.set(None);
                state.diff_error.set(None);
            }
            Err(error) => state.changes_error.set(Some(error.to_string())),
        }
        state.loading.set(false);
    });
}

fn select_changed_file(ticket_id: String, path: String, state: ChangedFilesState) {
    state.selected_path.set(Some(path.clone()));
    state.diff.set(None);
    state.diff_error.set(None);
    state.diff_loading.set(true);
    spawn_local(async move {
        let result = crate::app::fns::get_file_diff(ticket_id, path.clone()).await;
        if state.selected_path.get_untracked().as_deref() != Some(path.as_str()) {
            return;
        }
        state.diff_loading.set(false);
        match result {
            Ok(diff) => state.diff.set(Some(diff)),
            Err(error) => state.diff_error.set(Some(error.to_string())),
        }
    });
}

fn render_changed_files_body(ticket_id: String, state: ChangedFilesState) -> AnyView {
    let loading = state.loading.get();
    let changes_error = state.changes_error.get();
    let selected = state.selected_path.get();
    let diff = state.diff.get();
    let diff_loading = state.diff_loading.get();
    let diff_error = state.diff_error.get();
    match state.changes.get() {
        Some(changes) => changed_files_loaded_view(
            ticket_id,
            changes,
            state,
            loading,
            changes_error,
            selected,
            diff,
            diff_loading,
            diff_error,
        ),
        None => {
            if loading {
                view! {
                    <p class="muted changed-files-loading" data-testid="changed-files-loading" role="status">
                        "Loading changed files..."
                    </p>
                }
                .into_any()
            } else if let Some(error) = changes_error {
                view! {
                    <p class="error changed-files-error" data-testid="changed-files-error" role="alert">
                        {error}
                    </p>
                }
                .into_any()
            } else {
                view! {
                    <p class="muted changed-files-empty" data-testid="changed-files-empty">
                        "Load changed files to inspect this ticket's diff."
                    </p>
                }
                .into_any()
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::unit_arg)] // the empty Leptos fragment view is a unit-shaped view
fn changed_files_loaded_view(
    ticket_id: String,
    changes: TicketChangesDto,
    state: ChangedFilesState,
    loading: bool,
    changes_error: Option<String>,
    selected: Option<String>,
    diff: Option<FileDiffDto>,
    diff_loading: bool,
    diff_error: Option<String>,
) -> AnyView {
    let range_line = match (&changes.baseline_sha, &changes.head_sha) {
        (Some(base), Some(head)) => Some(format!(
            "Comparing {}..{}",
            short_sha(base),
            short_sha(head)
        )),
        (Some(base), None) => Some(format!("Comparing {} to the working tree", short_sha(base))),
        _ => None,
    };
    let error_view = changes.error.clone().or(changes_error).map(|error| {
        view! {
            <p class="error changed-files-error" data-testid="changed-files-error" role="alert">
                {error}
            </p>
        }
    });
    let truncated_notice = changes.truncated.then(|| {
        view! {
            <p class="chip warn changed-files-truncated" data-testid="changed-files-truncated">
                "Changed file list truncated to display limits."
            </p>
        }
    });
    let loading_notice = loading.then(|| {
        view! {
            <p class="muted changed-files-loading" data-testid="changed-files-loading" role="status">
                "Refreshing changed files..."
            </p>
        }
    });
    let files_rows: Vec<AnyView> = changes
        .files
        .iter()
        .cloned()
        .map(|file| {
            let ChangedFileDto {
                path,
                old_path,
                status,
                additions,
                deletions,
                binary,
                truncated,
            } = file;
            let is_selected = selected.as_deref() == Some(path.as_str());
            let row_class = if is_selected {
                "changed-file selected"
            } else {
                "changed-file"
            };
            let pressed = if is_selected { "true" } else { "false" };
            let status_class = format!("file-status file-status-{}", status_class_token(&status));
            let old_path_view = old_path.map(|old| {
                view! {
                    <span class="changed-file-old muted">{format!("from {old}")}</span>
                }
            });
            let binary_badge = binary.then(|| {
                view! { <span class="badge file-badge">"binary"</span> }
            });
            let truncated_badge = truncated.then(|| {
                view! { <span class="badge warn file-badge">"truncated"</span> }
            });
            let click_ticket = ticket_id.clone();
            let click_path = path.clone();
            let data_path = path.clone();
            let data_status = status.clone();
            let path_label = path;
            let status_label = status;
            view! {
                <li class="changed-file-item">
                    <button
                        type="button"
                        class=row_class
                        data-testid="changed-file"
                        data-path=data_path
                        data-status=data_status
                        aria-pressed=pressed
                        on:click=move |_| {
                            select_changed_file(click_ticket.clone(), click_path.clone(), state);
                        }
                    >
                        <span class="changed-file-path">{path_label}</span>
                        {old_path_view}
                        <span class=status_class>{status_label}</span>
                        <span class="changed-file-stats">
                            {format!("+{additions}/-{deletions}")}
                        </span>
                        {binary_badge}
                        {truncated_badge}
                    </button>
                </li>
            }
            .into_any()
        })
        .collect();

    let list_view: AnyView = if files_rows.is_empty() {
        view! {
            <p class="muted changed-files-empty" data-testid="changed-files-empty">
                "No changed files for this ticket."
            </p>
        }
        .into_any()
    } else {
        view! {
            <ul class="changed-file-list">{files_rows}</ul>
        }
        .into_any()
    };

    let diff_area: AnyView = if let Some(diff) = diff {
        diff_view(&diff)
    } else if diff_loading {
        view! {
            <p class="muted diff-loading" data-testid="diff-loading" role="status">
                "Loading diff..."
            </p>
        }
        .into_any()
    } else if let Some(error) = diff_error {
        view! {
            <p class="error diff-error" data-testid="diff-error" role="alert">
                {error}
            </p>
        }
        .into_any()
    } else if selected.is_some() {
        view! {
            <p class="muted diff-placeholder" data-testid="diff-placeholder">
                "Select a changed file to view its diff."
            </p>
        }
        .into_any()
    } else {
        view! { <></> }.into_any()
    };

    view! {
        <div class="changed-files-results">
            {range_line.map(|line| {
                view! { <p class="muted changes-range" data-testid="changes-range">{line}</p> }
            })}
            {error_view}
            {loading_notice}
            {truncated_notice}
            {list_view}
            {diff_area}
        </div>
    }
    .into_any()
}

fn short_sha(sha: &str) -> String {
    sha.chars().take(12).collect()
}

fn status_class_token(status: &str) -> &'static str {
    match status {
        "added" => "added",
        "deleted" => "deleted",
        "renamed" => "renamed",
        "typechange" => "typechange",
        "modified" => "modified",
        _ => "modified",
    }
}

/// Side-by-side two-column diff view: old line number/text on the left, new
/// line number/text on the right, with hunk headers and empty opposite cells
/// for added/deleted lines. All text is rendered through Leptos interpolation
/// (HTML-escaped).
#[allow(clippy::unit_arg)] // the empty Leptos fragment view is a unit-shaped view
fn diff_view(diff: &FileDiffDto) -> AnyView {
    let FileDiffDto {
        path,
        old_path,
        status,
        binary,
        truncated,
        hunks,
    } = diff;
    let status_class = format!("file-status file-status-{}", status_class_token(status));
    let old_path_view = old_path.as_ref().map(|old| {
        view! { <span class="diff-old-path muted">{format!("from {old}")}</span> }
    });
    let binary_notice = binary.then(|| {
        view! {
            <p class="chip warn diff-notice" data-testid="diff-binary">
                "Binary file — diff is not shown."
            </p>
        }
    });
    let truncated_notice = truncated.then(|| {
        view! {
            <p class="chip warn diff-notice" data-testid="diff-truncated">
                "Diff truncated to safe display limits."
            </p>
        }
    });

    let body: AnyView = if *binary {
        view! { <></> }.into_any()
    } else if hunks.is_empty() {
        view! {
            <p class="muted diff-empty" data-testid="diff-empty">
                "No textual changes to display."
            </p>
        }
        .into_any()
    } else {
        let mut rows: Vec<AnyView> = Vec::new();
        for hunk in hunks {
            let header = hunk.header.clone();
            rows.push(
                view! {
                    <tr class="diff-hunk">
                        <td colspan="4" class="diff-hunk-header">{header}</td>
                    </tr>
                }
                .into_any(),
            );
            for line in &hunk.lines {
                let kind = match line.kind.as_str() {
                    "added" => "added",
                    "deleted" => "deleted",
                    _ => "context",
                };
                let old_present = line.old_line.is_some();
                let new_present = line.new_line.is_some();
                let old_num = line
                    .old_line
                    .map(|number| number.to_string())
                    .unwrap_or_default();
                let new_num = line
                    .new_line
                    .map(|number| number.to_string())
                    .unwrap_or_default();
                let old_text = if old_present {
                    line.text.clone()
                } else {
                    String::new()
                };
                let new_text = if new_present {
                    line.text.clone()
                } else {
                    String::new()
                };
                let row_class = format!("diff-line-{kind}");
                let old_class = if old_present {
                    format!("diff-old diff-line-text diff-line-{kind}")
                } else {
                    "diff-old diff-line-text diff-line-empty".to_string()
                };
                let new_class = if new_present {
                    format!("diff-new diff-line-text diff-line-{kind}")
                } else {
                    "diff-new diff-line-text diff-line-empty".to_string()
                };
                rows.push(
                    view! {
                        <tr class=row_class>
                            <td class="diff-old diff-line-num">{old_num}</td>
                            <td class=old_class data-testid="diff-line-old">{old_text}</td>
                            <td class="diff-new diff-line-num">{new_num}</td>
                            <td class=new_class data-testid="diff-line-new">{new_text}</td>
                        </tr>
                    }
                    .into_any(),
                );
            }
        }
        view! {
            <div class="diff-scroll">
                <table class="diff-table">
                    <thead>
                        <tr>
                            <th colspan="2" class="diff-col-old">"Old"</th>
                            <th colspan="2" class="diff-col-new">"New"</th>
                        </tr>
                    </thead>
                    <tbody>{rows}</tbody>
                </table>
            </div>
        }
        .into_any()
    };

    view! {
        <div class="diff-view" data-testid="diff-view">
            <div class="diff-header">
                <span class="diff-path">{path.clone()}</span>
                {old_path_view}
                <span class=status_class>{status.clone()}</span>
            </div>
            {binary_notice}
            {truncated_notice}
            {body}
        </div>
    }
    .into_any()
}

#[allow(clippy::too_many_arguments)]
fn detail_view(
    data: TicketDetail,
    board: RwSignal<BoardData>,
    board_refresh: Arc<BoardRefreshState>,
    detail: RwSignal<Option<TicketDetail>>,
    detail_refresh: Arc<DetailRefreshState>,
    message: RwSignal<Option<String>>,
    transcript_session: RwSignal<Option<String>>,
    transcript_ticket: RwSignal<Option<String>>,
    transcript: RwSignal<Option<TranscriptData>>,
    transcript_refresh: Arc<TranscriptRefreshState>,
) -> impl IntoView {
    let resume_id = data.id.clone();
    let stop_id = data.id.clone();
    let approve_id = data.id.clone();
    let host_tool_approve_id = data.id.clone();
    // The detail's id is the ticket's — the session-open action targets the
    // ticket (the server picks the role).
    let ticket_id = data.id.clone();
    let changes_ticket_id = data.id.clone();
    let has_changes_section = data.change_id.is_some();
    let close_detail_refresh = detail_refresh.clone();
    let resume_board_refresh = board_refresh.clone();
    let resume_detail_refresh = detail_refresh.clone();
    let stop_board_refresh = board_refresh.clone();
    let stop_detail_refresh = detail_refresh.clone();
    let approve_board_refresh = board_refresh.clone();
    let approve_detail_refresh = detail_refresh.clone();
    let session_board_refresh = board_refresh.clone();
    let session_detail_refresh = detail_refresh.clone();
    let browser_facing =
        ticket_browser_facing(data.verification_plan.as_ref(), data.dashboard_facing);
    let browser_e2e_passed = data
        .test_results
        .as_ref()
        .and_then(|results| results.e2e.as_ref())
        .is_some_and(SuiteResultDto::is_valid_executed_browser_e2e);
    let browser_verification_section = browser_verification_view(
        browser_facing,
        browser_e2e_passed,
        data.browser_verification.clone(),
    );
    // Same-origin deep links: the OpenCode session page is reached through
    // this dashboard's own reverse proxy under `/opencode/?session={id}`, from
    // any browser that can reach the board, with no published OpenCode port
    // and no basic-auth prompt (the proxy carries the credentials). The
    // trailing-slash mount keeps OpenCode's relative UI assets under
    // `/opencode/...`, which the proxy strips before forwarding to OpenCode.

    view! {
        <div class="detail">
            <div class="detail-head">
                <h2 class="detail-title">{data.title.clone()}</h2>
                <span class="chip">{data.status.clone()}</span>
                <button
                    class="button close"
                    title="Close"
                    on:click=move |_| {
                        close_detail_refresh.invalidate_open();
                        detail.set(None);
                        transcript_session.set(None);
                        transcript_ticket.set(None);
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
                let resume_board_refresh = resume_board_refresh.clone();
                let resume_detail_refresh = resume_detail_refresh.clone();
                let stop_board_refresh = stop_board_refresh.clone();
                let stop_detail_refresh = stop_detail_refresh.clone();
                let host_tool_id = host_tool_approve_id.clone();
                let host_tool_board_refresh = board_refresh.clone();
                let host_tool_detail_refresh = detail_refresh.clone();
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
                        {host_tool_install_view(
                            &blocked,
                            host_tool_id,
                            board,
                            host_tool_board_refresh,
                            detail,
                            host_tool_detail_refresh,
                            message,
                        )}
                        <div class="card-actions">
                            <button
                                class="button"
                                on:click=move |_| {
                                    run_action(
                                        crate::app::fns::resume_ticket(resume_id.clone()),
                                        board,
                                        resume_board_refresh.clone(),
                                        detail,
                                        resume_detail_refresh.clone(),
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
                                        crate::app::fns::stop_sessions(stop_id.clone()),
                                        board,
                                        stop_board_refresh.clone(),
                                        detail,
                                        stop_detail_refresh.clone(),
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

            {data
                .definition_of_ready_refusal
                .clone()
                .map(definition_of_ready_refusal_view)}

            {data.intake.clone().map(|intake| {
                // Guided intake (design D1): what the creator supplied at
                // creation — the free-text goal plus the one-per-line lists
                // the planner is prompted with. Absent when they supplied
                // nothing.
                let IntakeInfo { goal, constraints, acceptance } = intake;
                view! {
                    <section class="detail-section intake">
                        <h3>"Intake"</h3>
                        {goal.map(|goal| view! { <p class="intake-goal">{goal}</p> })}
                        {(!constraints.is_empty()).then(|| {
                            view! {
                                <div class="intake-group">
                                    <p class="intake-label">"Constraints"</p>
                                    <ul class="intake-list">
                                        {constraints
                                            .iter()
                                            .map(|item| view! { <li>{item.clone()}</li> })
                                            .collect::<Vec<_>>()}
                                    </ul>
                                </div>
                            }
                        })}
                        {(!acceptance.is_empty()).then(|| {
                            view! {
                                <div class="intake-group">
                                    <p class="intake-label">"Acceptance criteria"</p>
                                    <ul class="intake-list">
                                        {acceptance
                                            .iter()
                                            .map(|item| view! { <li>{item.clone()}</li> })
                                            .collect::<Vec<_>>()}
                                    </ul>
                                </div>
                            }
                        })}
                    </section>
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
                                        crate::app::fns::approve_ticket(approve_id.clone()),
                                        board,
                                        approve_board_refresh.clone(),
                                        detail,
                                        approve_detail_refresh.clone(),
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
                                // The factory rule is served by the dashboard
                                // (`/api/files/openspec/{*path}`): a working link,
                                // not a file:// path browsers refuse to follow.
                                <p class="muted">
                                    "Factory rule — "
                                    <a
                                        class="link"
                                        href="/api/files/openspec/config.yaml"
                                        target="_blank"
                                        rel="noopener"
                                    >
                                        "openspec/config.yaml"
                                    </a>
                                </p>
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

            {data.current_state_doc.clone().map(|doc| {
                view! {
                    <section class="detail-section current-state">
                        <h3>"Current state"</h3>
                        <pre class="doc">{doc}</pre>
                    </section>
                }
            })}

            {has_changes_section.then(|| changed_files_section(changes_ticket_id.clone()))}

            {data.environment_preflight.clone().map(environment_preflight_view)}

            {browser_verification_section}

            {data.test_results.clone().map(test_results_view)}

            {data.verification_plan.clone().map(verification_plan_view)}

            {data.lifecycle.clone().map(lifecycle_view)}

            {data.intent_proof.clone().map(intent_proof_view)}

            {best_practices_audit_view(data.best_practices_audit.clone())}

            <section class="detail-section">
                <h3>"Sessions"</h3>
                <ul class="sessions">
                    {data
                        .sessions
                        .iter()
                        .map(|session| {
                            let link = (!session.closed)
                                .then(|| opencode_session_link(&session.session_id));
                            let ticket = data.id.clone();
                            let sid = session.session_id.clone();
                            let refresh = transcript_refresh.clone();
                            let model_info = session
                                .model
                                .as_deref()
                                .map(str::trim)
                                .filter(|model| !model.is_empty())
                                .map(parse_session_model);
                            let model_view: AnyView = match model_info {
                                Some((model_ref, effort)) => {
                                    let title = format!("{model_ref} (effort {effort})");
                                    view! {
                                        <span class="session-model-info" title=title>
                                            <span class="session-model">{model_ref}</span>
                                            <span class="session-effort">
                                                {format!("effort: {effort}")}
                                            </span>
                                        </span>
                                    }
                                    .into_any()
                                }
                                None => view! {
                                    <span class="session-model-info">
                                        <span class="session-model session-model-unknown">
                                            "model unknown"
                                        </span>
                                    </span>
                                }
                                .into_any(),
                            };
                            let state = if session.closed {
                                "closed"
                            } else if session.active {
                                "active"
                            } else {
                                "idle"
                            };
                            let state_class =
                                format!("chip session-state session-state-{state}");
                            view! {
                                <li class="session">
                                    <span class="chip">{session.role.clone()}</span>
                                    <span class="muted session-id">{session.session_id.clone()}</span>
                                    {model_view}
                                    {session
                                        .active
                                        .then(|| view! { <span class="dot active" title="generating"></span> })}
                                    <span class=state_class>{state}</span>
                                    {link
                                        .map(|link| {
                                            view! {
                                                <a class="link" href=link target="_blank" rel="noopener">
                                                    "open in OpenCode"
                                                </a>
                                            }
                                        })}
                                    <button
                                        class="button"
                                        on:click=move |_| {
                                            open_transcript_action(
                                                ticket.clone(),
                                                sid.clone(),
                                                transcript_session,
                                                transcript_ticket,
                                                transcript,
                                                refresh.clone(),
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
                            crate::app::fns::open_session(ticket_id.clone(), None, None),
                            board,
                            session_board_refresh.clone(),
                            detail,
                            session_detail_refresh.clone(),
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
    transcript_ticket: RwSignal<Option<String>>,
    transcript: RwSignal<Option<TranscriptData>>,
    transcript_refresh: Arc<TranscriptRefreshState>,
) -> impl IntoView {
    view! {
        <div class="transcript">
            <div class="detail-head">
                <h3>"Transcript — "{session_id.clone()}</h3>
                {data
                    .as_ref()
                    .filter(|data| data.generating || data.live)
                    .map(|data| {
                        let title = if data.generating {
                            "generating"
                        } else {
                            "receiving live output"
                        };
                        view! { <span class="dot active" title=title></span> }
                    })}
                <button
                    class="button close"
                    title="Close"
                    on:click=move |_| {
                        transcript_refresh.next_generation();
                        transcript_session.set(None);
                        transcript_ticket.set(None);
                        transcript.set(None);
                    }
                >
                    "×"
                </button>
            </div>
            {match data {
                Some(data) => {
                    let messages = normalized_messages(&data.messages);
                    let empty = messages.is_empty();
                    let error = data.error.clone();
                    view! {
                        <div class="messages">
                            {messages
                                .into_iter()
                                .filter_map(message_view)
                                .collect::<Vec<_>>()}
                            {empty.then(|| view! { <p class="muted">"No messages yet."</p> })}
                            {error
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

/// Renderable messages in reverse chronological newest-first order, preserving
/// the relative order of entries without a timestamp at the end.
/// Blank/unrenderable rows are suppressed.
fn normalized_messages(messages: &[TranscriptMessage]) -> Vec<&TranscriptMessage> {
    let mut messages: Vec<&TranscriptMessage> = messages
        .iter()
        .filter(|message| message.is_renderable())
        .collect();
    messages.sort_by(|a, b| match (a.at.as_deref(), b.at.as_deref()) {
        (Some(a), Some(b)) => b.cmp(a),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    });
    messages
}

/// One transcript message: user/plain messages keep the legacy `.msg-*` and
/// `.msg-text` markup; assistant messages with structured parts render their
/// parts (text, reasoning, tool, subagent). Assistant headers show the model
/// and effort level; `model-switched` entries render a from → to notice and
/// system prompts render as a collapsed detail block.
fn message_view(entry: &TranscriptMessage) -> Option<AnyView> {
    if !entry.is_renderable() {
        return None;
    }
    if entry.role == "system" {
        return Some(
            view! {
                <details class="msg msg-system">
                    <summary>"System prompt"</summary>
                    <pre class="msg-text">{entry.text.clone()}</pre>
                </details>
            }
            .into_any(),
        );
    }
    if entry.role == "model-switched" && entry.model.is_some() {
        return Some(model_switch_view(entry));
    }
    if entry.parts.is_empty() {
        return Some(
            view! {
                <div class=format!("msg msg-{}", entry.role)>
                    {message_head(entry)}
                    <pre class="msg-text">{entry.text.clone()}</pre>
                </div>
            }
            .into_any(),
        );
    }
    Some(
        view! {
            <div class=format!("msg msg-{}", entry.role)>
                {message_head(entry)}
                {entry
                    .parts
                    .iter()
                    .map(part_view)
                    .collect::<Vec<_>>()}
            </div>
        }
        .into_any(),
    )
}

fn message_head(entry: &TranscriptMessage) -> AnyView {
    view! {
        <div class="msg-head">
            <span class="msg-role">{entry.role.clone()}</span>
            {entry.model.as_ref().map(model_badge)}
        </div>
    }
    .into_any()
}

fn model_badge(model: &TranscriptModel) -> AnyView {
    let model_ref = model.model_ref();
    let effort = model.effort().to_string();
    let title = model.describe();
    view! {
        <span class="msg-model-info" title=title>
            <span class="msg-model">{model_ref}</span>
            <span class="msg-effort">{format!("effort: {effort}")}</span>
        </span>
    }
    .into_any()
}

fn model_switch_view(entry: &TranscriptMessage) -> AnyView {
    let mut sides: Vec<AnyView> = Vec::new();
    if let Some(previous) = &entry.previous_model {
        sides.push(
            view! {
                <span class="model-side">
                    <span class="model-side-label">"from"</span>
                    {model_badge(previous)}
                </span>
            }
            .into_any(),
        );
        sides.push(view! { <span class="model-arrow" aria-hidden="true">"→"</span> }.into_any());
    }
    if let Some(current) = &entry.model {
        let side_label = if entry.previous_model.is_some() {
            "to"
        } else {
            "model"
        };
        sides.push(
            view! {
                <span class="model-side">
                    <span class="model-side-label">{side_label}</span>
                    {model_badge(current)}
                </span>
            }
            .into_any(),
        );
    }
    let label = if entry.previous_model.is_some() {
        "model changed"
    } else {
        "model switch"
    };
    view! {
        <div class="msg msg-model-switched">
            <div class="msg-head">
                <span class="msg-role">{label}</span>
            </div>
            <div class="msg-model-change">{sides}</div>
        </div>
    }
    .into_any()
}

/// One structured part of an assistant message. Recurses into a subagent's
/// embedded child transcript.
fn part_view(part: &TranscriptPart) -> AnyView {
    match part {
        TranscriptPart::Text { text } => view! {
            <pre class="msg-text part part-text">{text.clone()}</pre>
        }
        .into_any(),
        TranscriptPart::Reasoning { text } => view! {
            <details class="part part-reasoning">
                <summary>"Reasoning"</summary>
                <pre class="part-text">{text.clone()}</pre>
            </details>
        }
        .into_any(),
        TranscriptPart::Tool {
            name,
            status,
            input,
            output,
            error,
            exit,
            truncated,
            output_ref,
            ..
        } => {
            let live = matches!(status.as_str(), "streaming" | "running");
            let exit_view = exit
                .clone()
                .map(|exit| view! { <span class="part-exit">"exit "{exit}</span> });
            let truncated_view = truncated.then(|| {
                view! { <span class="part-truncated muted">"output truncated"</span> }
            });
            let output_ref_view = output_ref.clone().map(|reference| {
                view! { <div class="part-output-ref muted">"Source: "{reference}</div> }
            });
            view! {
                <div class="part part-tool" data-status=status.clone()>
                    <div class="part-head">
                        <span class="part-name">{name.clone()}</span>
                        <span class=format!("part-status status-{status}")>
                            {status.clone()}
                        </span>
                        {exit_view}
                    </div>
                    {input
                        .clone()
                        .map(|input| view! { <pre class="part-input">{input}</pre> })}
                    {output
                        .clone()
                        .map(|output| {
                            view! {
                                <pre class=format!(
                                    "part-output{}",
                                    if live { " live" } else { "" }
                                )>{output}</pre>
                            }
                        })}
                    {truncated_view}
                    {error
                        .clone()
                        .map(|error| view! { <pre class="part-error">{error}</pre> })}
                    {output_ref_view}
                </div>
            }
            .into_any()
        }
        TranscriptPart::Subagent {
            name,
            status,
            agent,
            description,
            prompt,
            session_id,
            error,
            transcript,
            ..
        } => view! {
            <div class="part part-subagent" data-status=status.clone()>
                <div class="part-head">
                    <span class="part-name">{name.clone()}</span>
                    <span class=format!("part-status status-{status}")>
                        {status.clone()}
                    </span>
                </div>
                <div class="subagent-meta">
                    {agent
                        .clone()
                        .map(|agent| view! { <span class="subagent-agent">{agent}</span> })}
                    {description
                        .clone()
                        .map(|description| {
                            view! { <span class="subagent-description">{description}</span> }
                        })}
                    {session_id
                        .clone()
                        .map(|id| view! { <span class="muted session-id">{id}</span> })}
                </div>
                {prompt
                    .clone()
                    .map(|prompt| view! { <pre class="part-input">{prompt}</pre> })}
                {error
                    .clone()
                    .map(|error| view! { <pre class="part-error">{error}</pre> })}
                <div class="subagent-messages">
                    {{
                        let child_messages = normalized_messages(transcript);
                        if child_messages.is_empty() {
                            view! { <p class="muted">"No child output yet."</p> }.into_any()
                        } else {
                            child_messages
                                .into_iter()
                                .filter_map(message_view)
                                .collect::<Vec<_>>()
                                .into_any()
                        }
                    }}
                </div>
            </div>
        }
        .into_any(),
    }
}

/// The OpenCode session page's same-origin path:
/// `/opencode/?session={id}`. The trailing-slash mount keeps OpenCode's
/// relative web UI assets under `/opencode/...`; the dashboard's reverse proxy
/// strips the mount prefix before forwarding to OpenCode. The drill-down
/// renders on click in the browser, so the hydrate build runs this client-side.
#[cfg(feature = "hydrate")]
fn opencode_session_link(session_id: &str) -> String {
    format!("{}/?session={}", crate::OPENCODE_MOUNT, session_id)
}

/// The SSR twin: the drill-down is never rendered server-side (it opens on
/// click in the browser), so this only keeps the shared view code compiling.
#[cfg(not(feature = "hydrate"))]
fn opencode_session_link(session_id: &str) -> String {
    format!("{}/?session={}", crate::OPENCODE_MOUNT, session_id)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::{
        BoardIsland, BoardRefreshState, ChangedFilesState, DetailRefreshState,
        PRD_DISCOVERY_ACCEPT, TranscriptRefreshState, best_practices_audit_view,
        board_event_refreshes_detail, browser_verification_view, card_view, changed_files_panel,
        changed_files_section, column_label, creation_step_label, definition_of_ready_refusal_view,
        detail_view, diff_view, empty_board_hint, environment_preflight_view,
        host_tool_install_view, intent_proof_view, message_view, next_column, normalized_messages,
        opencode_session_link, parse_session_model, prd_discovery_error_view, prd_discovery_panel,
        prd_discovery_result_view, project_switch_testid, should_apply_prd_refresh,
        test_results_view, ticket_browser_facing, verification_plan_view,
    };
    use crate::dto::{
        AttestationWarningInfo, BestPracticesAuditInfo, BlockedInfo, BoardData, BoardEvent,
        BrowserVerificationDto, ChangedFileDto, CompactAttestationInfo, DiffHunkDto, DiffLineDto,
        EnvironmentPreflightDto, FileDiffDto, GateRefusalDto, HostToolInstallInfo,
        HostToolInstallItemInfo, IntentClaimDto, IntentProofDto, KeptPieceInfo, MutationError,
        OmittedPieceInfo, PlannedSuiteDto, PracticeAttestationInfo, PrdDiscoveryGroupDto,
        PrdDiscoveryIdeaDto, PrdDiscoveryIntentDto, PrdDiscoveryProofDto, PrdDiscoveryRecordDto,
        PrdDiscoverySourceDto, PrdDiscoveryTicketDto, ProbedExecutableDto, ProofArtifactDto,
        QaAdherenceInfo, SuiteResultDto, TestResultsDto, TicketChangesDto, TicketDetail,
        TicketSummary, TranscriptMessage, TranscriptModel, VerificationPlanDto,
    };
    use leptos::prelude::*;

    #[test]
    fn session_model_parses_variant_and_defaults_effort() {
        assert_eq!(
            parse_session_model("litellm/deepseek-ai/DeepSeek-V4-Flash#high"),
            (
                "litellm/deepseek-ai/DeepSeek-V4-Flash".to_string(),
                "high".to_string()
            )
        );
        assert_eq!(
            parse_session_model("anthropic/claude-sonnet-4"),
            (
                "anthropic/claude-sonnet-4".to_string(),
                "default".to_string()
            )
        );
    }

    #[test]
    fn transcript_messages_render_newest_first_without_blanks() {
        let message = |role: &str, text: &str, at: Option<&str>| TranscriptMessage {
            role: role.to_string(),
            text: text.to_string(),
            at: at.map(str::to_string),
            ..Default::default()
        };
        let messages = vec![
            message("assistant", "third", Some("2026-01-01T00:00:03+00:00")),
            message("generic", "", Some("2026-01-01T00:00:00+00:00")),
            message("system", "system prompt", Some("2026-01-01T00:00:01+00:00")),
            message("user", "first", Some("2026-01-01T00:00:02+00:00")),
            TranscriptMessage {
                role: "model-switched".to_string(),
                at: Some("2026-01-01T00:00:04+00:00".to_string()),
                model: Some(TranscriptModel {
                    provider: "litellm".to_string(),
                    id: "model-a".to_string(),
                    variant: None,
                }),
                ..Default::default()
            },
        ];
        let normalized = normalized_messages(&messages);
        let roles: Vec<&str> = normalized
            .iter()
            .map(|message| message.role.as_str())
            .collect();
        assert_eq!(roles, vec!["model-switched", "assistant", "user", "system"]);
        assert!(message_view(&messages[1]).is_none());
    }

    #[test]
    fn transcript_untimed_messages_stay_last_in_original_order() {
        let message = |role: &str, text: &str, at: Option<&str>| TranscriptMessage {
            role: role.to_string(),
            text: text.to_string(),
            at: at.map(str::to_string),
            ..Default::default()
        };
        let messages = vec![
            message("user", "untimed one", None),
            message("assistant", "earlier", Some("2026-01-01T00:00:01+00:00")),
            message("user", "untimed two", None),
            message("assistant", "latest", Some("2026-01-01T00:00:02+00:00")),
        ];
        let normalized = normalized_messages(&messages);
        let texts: Vec<&str> = normalized
            .iter()
            .map(|message| message.text.as_str())
            .collect();
        assert_eq!(
            texts,
            vec!["latest", "earlier", "untimed one", "untimed two"]
        );
    }

    fn host_tool_plan(
        tool: &str,
        package_manager: &str,
        sudo_required: bool,
        reason: Option<&str>,
    ) -> HostToolInstallInfo {
        HostToolInstallInfo {
            tool: tool.to_string(),
            package_manager: package_manager.to_string(),
            packages: vec![tool.to_string()],
            install_command: format!(
                "{}apt-get install -y --no-install-recommends {tool}",
                if sudo_required { "sudo " } else { "" }
            ),
            requires_approval: true,
            sudo_required,
            reason: reason.map(str::to_string),
        }
    }

    fn blocked_host_tools(
        host_tools: Vec<HostToolInstallItemInfo>,
        host_tool: Option<HostToolInstallInfo>,
    ) -> BlockedInfo {
        BlockedInfo {
            case: "host_tool_installation".to_string(),
            case_label: "host tool installation".to_string(),
            reason: "missing host tools request permission to install on the host".to_string(),
            evidence: vec!["host-tool:zip".to_string()],
            prior_status: "verifying".to_string(),
            blocked_at: "2026-12-30T00:00:00+00:00".to_string(),
            host_tool,
            host_tools,
        }
    }

    fn render_host_tool_panel(blocked: BlockedInfo) -> String {
        Owner::new().with(move || {
            let board = RwSignal::new(BoardData::default());
            let detail = RwSignal::new(None);
            let message = RwSignal::new(None);
            host_tool_install_view(
                &blocked,
                "t1".to_string(),
                board,
                Arc::new(BoardRefreshState::default()),
                detail,
                Arc::new(DetailRefreshState::default()),
                message,
            )
            .to_html()
        })
    }

    #[test]
    fn host_tool_panel_renders_multiple_planned_and_manual_items() {
        let blocked = blocked_host_tools(
            vec![
                HostToolInstallItemInfo {
                    tool: "zip".to_string(),
                    plan: Some(host_tool_plan(
                        "zip",
                        "apt-get",
                        true,
                        Some("sudo password required"),
                    )),
                    manual_guidance: None,
                },
                HostToolInstallItemInfo {
                    tool: "ripgrep".to_string(),
                    plan: None,
                    manual_guidance: Some(
                        "install `ripgrep` manually or provide it on the host PATH".to_string(),
                    ),
                },
            ],
            None,
        );
        let html = render_host_tool_panel(blocked);
        assert!(html.contains("data-testid=\"host-tool-install\""), "{html}");
        assert!(
            html.contains("Permission requested to install missing host tools on the host"),
            "{html}"
        );
        assert!(html.contains("host-tool-list"), "{html}");
        assert_eq!(
            html.matches("data-testid=\"host-tool-item\"").count(),
            2,
            "{html}"
        );
        assert!(html.contains("zip"), "{html}");
        assert!(html.contains("apt-get"), "{html}");
        assert!(
            html.contains("sudo apt-get install -y --no-install-recommends zip"),
            "{html}"
        );
        assert!(html.contains("sudo password required"), "{html}");
        assert!(html.contains("ripgrep"), "{html}");
        assert!(html.contains("install `ripgrep` manually"), "{html}");
        assert!(
            html.contains("data-testid=\"host-tool-manual-guidance\""),
            "{html}"
        );
        assert!(html.contains("data-testid=\"approve-host-tool\""), "{html}");
        assert!(
            html.contains("data-testid=\"host-tool-sudo-password\""),
            "{html}"
        );
    }

    #[test]
    fn host_tool_panel_manual_only_hides_approve_and_sudo_fields() {
        let blocked = blocked_host_tools(
            vec![
                HostToolInstallItemInfo {
                    tool: "ripgrep".to_string(),
                    plan: None,
                    manual_guidance: Some("install `ripgrep` manually on the host".to_string()),
                },
                HostToolInstallItemInfo {
                    tool: "fd".to_string(),
                    plan: None,
                    manual_guidance: Some("install `fd` manually on the host".to_string()),
                },
            ],
            None,
        );
        let html = render_host_tool_panel(blocked);
        assert!(html.contains("data-testid=\"host-tool-install\""), "{html}");
        assert_eq!(
            html.matches("data-testid=\"host-tool-item\"").count(),
            2,
            "{html}"
        );
        assert!(html.contains("ripgrep"), "{html}");
        assert!(html.contains("install `ripgrep` manually"), "{html}");
        assert!(html.contains("fd"), "{html}");
        assert!(html.contains("install `fd` manually"), "{html}");
        assert!(
            !html.contains("data-testid=\"approve-host-tool\""),
            "{html}"
        );
        assert!(
            !html.contains("data-testid=\"host-tool-sudo-password\""),
            "{html}"
        );
        assert!(html.contains("Resume the ticket"), "{html}");
    }

    #[test]
    fn host_tool_panel_hides_sudo_when_no_plan_requires_it() {
        let blocked = blocked_host_tools(
            vec![HostToolInstallItemInfo {
                tool: "tar".to_string(),
                plan: Some(host_tool_plan("tar", "scoop", false, None)),
                manual_guidance: None,
            }],
            None,
        );
        let html = render_host_tool_panel(blocked);
        assert!(html.contains("scoop"), "{html}");
        assert!(html.contains("data-testid=\"approve-host-tool\""), "{html}");
        assert!(
            !html.contains("data-testid=\"host-tool-sudo-password\""),
            "{html}"
        );
    }

    #[test]
    fn host_tool_panel_legacy_single_request_renders_as_one_planned_item() {
        let request = host_tool_plan("tar", "apt-get", true, Some("approval required"));
        let blocked = blocked_host_tools(Vec::new(), Some(request));
        let html = render_host_tool_panel(blocked);
        assert!(html.contains("data-testid=\"host-tool-install\""), "{html}");
        assert_eq!(
            html.matches("data-testid=\"host-tool-item\"").count(),
            1,
            "{html}"
        );
        assert!(html.contains("tar"), "{html}");
        assert!(html.contains("apt-get"), "{html}");
        assert!(
            html.contains("sudo apt-get install -y --no-install-recommends tar"),
            "{html}"
        );
        assert!(html.contains("approval required"), "{html}");
        assert!(html.contains("data-testid=\"approve-host-tool\""), "{html}");
        assert!(
            html.contains("data-testid=\"host-tool-sudo-password\""),
            "{html}"
        );
    }

    #[test]
    fn definition_of_ready_refusal_renders_every_criterion() {
        let refusal = GateRefusalDto {
            gate: "definition_of_ready".to_string(),
            unmet_criteria: vec![
                "the verification plan names repository-relative test paths for browser E2E"
                    .to_string(),
                "the browser E2E verification command is confirmed runnable".to_string(),
            ],
            decided_by: "rule-engine".to_string(),
            at: "2026-12-25T02:44:48+00:00".to_string(),
        };
        let html = Owner::new().with(|| definition_of_ready_refusal_view(refusal).to_html());
        assert!(html.contains("dor-refusal"), "{html}");
        assert!(html.contains("Definition of Ready failed"), "{html}");
        assert!(
            html.contains("repository-relative test paths for browser E2E"),
            "{html}"
        );
        assert!(html.contains("confirmed runnable"), "{html}");
        assert!(html.contains("2026-12-25T02:44:48+00:00"), "{html}");
    }

    #[test]
    fn system_prompt_renders_as_collapsed_details() {
        let system = TranscriptMessage {
            role: "system".to_string(),
            text: "follow the rules".to_string(),
            ..Default::default()
        };
        let html = Owner::new().with(|| message_view(&system).expect("system view").to_html());
        assert!(
            html.contains("<details class=\"msg msg-system\">"),
            "{html}"
        );
        assert!(html.contains("<summary>System prompt</summary>"), "{html}");
        assert!(html.contains("follow the rules"), "{html}");
        assert!(
            !html.contains(" open"),
            "details must start collapsed: {html}"
        );
    }

    #[test]
    fn session_link_targets_the_proxied_opencode_ui_mount() {
        assert_eq!(
            opencode_session_link("ses_abc123"),
            "/opencode/?session=ses_abc123"
        );
    }

    #[test]
    fn project_switch_testid_uses_project_name() {
        assert_eq!(project_switch_testid("alpha"), "project-switch-alpha");
        assert_eq!(project_switch_testid("a.b-c_d"), "project-switch-a.b-c_d");
    }

    #[test]
    fn empty_board_hint_names_active_project_and_scopes_the_board() {
        let hint = empty_board_hint(Some("alpha"), true);
        assert!(hint.contains("No tickets yet"), "{hint}");
        assert!(hint.contains("in alpha"), "{hint}");
        assert!(hint.contains("active project's tickets"), "{hint}");

        let bound = empty_board_hint(None, true);
        assert!(bound.contains("No tickets yet"), "{bound}");
        assert!(bound.contains("active project's tickets"), "{bound}");
    }

    #[test]
    fn creation_steps_map_to_user_facing_copy() {
        for (step, label) in [
            ("preparing", "Preparing project folder and initializing git"),
            ("openspec_init", "Initializing OpenSpec workspace"),
            (
                "opencode_init",
                "Running OpenCode /init to generate AGENTS.md",
            ),
            ("role_agents", "Installing role agent definitions"),
            ("codegraph_setup", "Configuring CodeGraph MCP server"),
            (
                "oh_my_opencode_slim",
                "Registering the oh-my-opencode-slim plugin",
            ),
            ("codegraph_index", "Indexing the project with CodeGraph"),
            ("finalizing", "Binding project to the factory"),
        ] {
            assert_eq!(creation_step_label(step), label);
        }
        assert_eq!(creation_step_label("custom_step"), "custom_step");
        assert_eq!(creation_step_label(""), "Bootstrapping project");
    }

    #[test]
    fn transcript_refresh_hints_coalesce_while_a_request_is_pending() {
        let refresh = TranscriptRefreshState::default();
        let generation = refresh.next_generation();

        assert!(refresh.begin(generation));
        for _ in 0..5 {
            assert!(!refresh.begin(generation));
        }

        assert!(refresh.finish(generation));
        assert!(!refresh.finish(generation));
    }

    #[test]
    fn transcript_responses_from_a_previous_session_are_stale() {
        let refresh = TranscriptRefreshState::default();
        let previous = refresh.next_generation();
        assert!(refresh.begin(previous));

        let current = refresh.next_generation();
        assert!(refresh.begin(current));
        assert!(!refresh.is_current(previous));
        assert!(!refresh.finish(previous));
        assert!(refresh.is_current(current));
        assert!(!refresh.finish(current));
    }

    #[test]
    fn role_columns_have_readable_labels_and_advance_along_the_lifecycle_chain() {
        assert_eq!(column_label("ux_researcher"), "UX Researcher");
        assert_eq!(column_label("ai_ml_engineer"), "AI/ML Engineer");
        assert_eq!(
            column_label("privacy_compliance_engineer"),
            "Privacy & Compliance Engineer"
        );
        assert_eq!(column_label("idea"), "Idea");

        assert_eq!(next_column("idea"), Some("ux_researcher"));
        assert_eq!(next_column("ux_researcher"), Some("product_designer"));
        assert_eq!(next_column("product_designer"), Some("proposed"));
        assert_eq!(next_column("proposed"), Some("ready"));
        assert_eq!(next_column("ready"), Some("implementing"));
        assert_eq!(next_column("implementing"), Some("frontend_engineer"));
        assert_eq!(next_column("security_engineer"), Some("technical_writer"));
        assert_eq!(next_column("verifying"), Some("devops_release_engineer"));
        assert_eq!(next_column("privacy_compliance_engineer"), Some("done"));
        assert_eq!(next_column("done"), None);
        assert_eq!(next_column("blocked"), None);
        assert_eq!(
            next_column("support_engineer"),
            Some("privacy_compliance_engineer")
        );
    }

    #[test]
    fn board_refresh_hints_coalesce_while_a_request_is_pending() {
        let refresh = BoardRefreshState::default();

        assert!(refresh.begin());
        for _ in 0..5 {
            assert!(!refresh.begin());
        }

        assert!(refresh.finish());
        assert!(!refresh.finish());
    }

    #[test]
    fn board_refresh_loops_until_idle_across_a_burst() {
        let refresh = BoardRefreshState::default();

        assert!(!refresh.finish());
        assert!(refresh.begin());
        // A burst while in flight only queues one follow-up.
        assert!(!refresh.begin());
        assert!(!refresh.begin());
        assert!(refresh.finish());
        // A hint during the follow-up queues one more follow-up.
        assert!(!refresh.begin());
        assert!(refresh.finish());
        // No hints left: the loop ends and the next begin starts fresh.
        assert!(!refresh.finish());
        assert!(refresh.begin());
        assert!(!refresh.finish());
    }

    #[test]
    fn detail_refresh_open_generation_rejects_stale_open_and_close() {
        let refresh = DetailRefreshState::default();
        let first = refresh.next_open_generation();
        assert!(refresh.is_open_current(first));
        assert_eq!(refresh.refresh_generation(), None);

        let second = refresh.next_open_generation();
        assert!(!refresh.is_open_current(first));
        assert!(refresh.is_open_current(second));
        assert!(!refresh.finish_open(first));
        assert_eq!(refresh.refresh_generation(), None);
        assert!(refresh.finish_open(second));
        assert_eq!(refresh.refresh_generation(), Some(second));

        refresh.invalidate_open();
        assert!(!refresh.is_open_current(second));
    }

    #[test]
    fn detail_refresh_cancel_clears_in_flight_and_queued_work() {
        let refresh = DetailRefreshState::default();
        assert!(refresh.begin());
        assert!(!refresh.begin());

        refresh.cancel();
        assert!(refresh.begin());
        assert!(!refresh.finish());
    }

    #[test]
    fn best_practices_audit_empty_state_is_explicit() {
        let html = Owner::new().with(|| best_practices_audit_view(Vec::new()).into_any().to_html());
        assert!(html.contains("Best practices audit"), "{html}");
        assert!(
            html.contains("No bestpractices audit records exist."),
            "{html}"
        );
    }

    #[test]
    fn best_practices_audit_renders_models_pieces_flags_and_qa() {
        let audits = vec![
            BestPracticesAuditInfo {
                role: "implementer".to_string(),
                outcome: "completed".to_string(),
                needed: Some(true),
                needfulness_reason: None,
                task_model: Some("litellm/deepseek-ai/DeepSeek-V4-Flash#high".to_string()),
                task_effort: Some("high".to_string()),
                selection_model: Some("provider/selector".to_string()),
                selection_effort: Some("default".to_string()),
                memory_version: Some("sha256:abc".to_string()),
                memory_path: Some(".unicron/memory/implementer.md".to_string()),
                memory_reused: false,
                memory_rebuilt: true,
                selected_documents: vec!["vol-01-code".to_string()],
                requested_pieces: vec!["vol-01-code#1-1-clarity".to_string()],
                kept_pieces: vec![
                    KeptPieceInfo {
                        id: "vol-01-code#1-1-clarity".to_string(),
                        document_id: "vol-01-code".to_string(),
                        chars: 42,
                        attestation: PracticeAttestationInfo {
                            status: "applied".to_string(),
                            evidence: Some("added focused tests".to_string()),
                        },
                    },
                    KeptPieceInfo {
                        id: "vol-01-code#2-3-tests".to_string(),
                        document_id: "vol-01-code".to_string(),
                        chars: 11,
                        attestation: PracticeAttestationInfo {
                            status: "missing".to_string(),
                            evidence: None,
                        },
                    },
                ],
                omitted_pieces: vec![
                    OmittedPieceInfo {
                        id: "vol-01-code#10-dup".to_string(),
                        document_id: Some("vol-01-code".to_string()),
                        chars: Some(80),
                        reason: "duplicate_subsumed".to_string(),
                    },
                    OmittedPieceInfo {
                        id: "vol-01-code#11-unknown".to_string(),
                        document_id: None,
                        chars: None,
                        reason: "unknown".to_string(),
                    },
                ],
                total_chars: 53,
                selection_ran: true,
                selection_skipped_reason: None,
                failure_stage: None,
                qa_adherence: None,
                timestamp: "2026-12-22T00:00:00+00:00".to_string(),
                ..Default::default()
            },
            BestPracticesAuditInfo {
                role: "verifier".to_string(),
                outcome: "skipped".to_string(),
                needed: Some(false),
                needfulness_reason: Some("no privacy surface changed".to_string()),
                memory_version: Some("sha256:abc".to_string()),
                memory_path: Some(".unicron/memory/verifier.md".to_string()),
                memory_reused: true,
                qa_adherence: Some(QaAdherenceInfo {
                    status: "fail".to_string(),
                    detail: Some("missing integration tests".to_string()),
                }),
                timestamp: "2026-12-22T00:01:00+00:00".to_string(),
                ..Default::default()
            },
        ];
        let html = Owner::new().with(|| best_practices_audit_view(audits).into_any().to_html());
        for expected in [
            "Best practices audit",
            "implementer",
            "completed",
            "memory reused",
            "memory rebuilt",
            "Project memory: rebuilt (version sha256:abc, .unicron/memory/implementer.md)",
            "Project memory: reused (version sha256:abc, .unicron/memory/verifier.md)",
            "Selection reused from project memory",
            "Kept characters: 53",
            "litellm/deepseek-ai/DeepSeek-V4-Flash",
            "effort: high",
            "provider/selector",
            "effort: default",
            "vol-01-code",
            "applied",
            "added focused tests",
            "duplicate/subsumed",
            "unknown",
            "Needed for this role",
            "verifier",
            "skipped",
            "Not needed",
            "no privacy surface changed",
            "QA adherence:",
            "missing integration tests",
        ] {
            assert!(html.contains(expected), "missing {expected:?} in {html}");
        }
        assert!(!html.contains("audit-attestation-missing"), "{html}");
        assert!(!html.contains("missing attestation"), "{html}");
        assert!(!html.contains("missing attestations"), "{html}");
        assert!(!html.contains("audit-missing-flag"), "{html}");
        assert!(html.contains("audit-memory-reused"), "{html}");
        assert!(html.contains("audit-memory-rebuilt"), "{html}");
        assert!(!html.contains("Budget:"), "{html}");
        assert!(!html.contains("over budget"), "{html}");
        assert!(!html.contains("over_budget"), "{html}");
    }

    #[test]
    fn legacy_over_budget_omission_renders_as_unknown() {
        let audit = BestPracticesAuditInfo {
            role: "implementer".to_string(),
            outcome: "completed".to_string(),
            omitted_pieces: vec![OmittedPieceInfo {
                id: "vol-01-code#9-big".to_string(),
                document_id: Some("vol-01-code".to_string()),
                chars: Some(500),
                reason: "over_budget".to_string(),
            }],
            timestamp: "2026-12-22T00:00:00+00:00".to_string(),
            ..Default::default()
        };
        let html =
            Owner::new().with(|| best_practices_audit_view(vec![audit]).into_any().to_html());
        assert!(html.contains("unknown"), "{html}");
        assert!(!html.contains("over budget"), "{html}");
        assert!(!html.contains("over_budget"), "{html}");
        assert!(!html.contains("Budget:"), "{html}");
    }

    #[test]
    fn legacy_audit_record_without_needfulness_renders_without_decision() {
        let audit = BestPracticesAuditInfo {
            role: "implementer".to_string(),
            outcome: "completed".to_string(),
            timestamp: "2026-12-22T00:00:00+00:00".to_string(),
            ..Default::default()
        };
        let html =
            Owner::new().with(|| best_practices_audit_view(vec![audit]).into_any().to_html());
        assert!(html.contains("implementer"), "{html}");
        assert!(html.contains("completed"), "{html}");
        assert!(!html.contains("audit-needfulness"), "{html}");
        assert!(!html.contains("Needed for this role"), "{html}");
        assert!(!html.contains("Not needed"), "{html}");
    }

    fn render_prd_panel() -> String {
        Owner::new().with(|| {
            let board = RwSignal::new(BoardData {
                project: Some("/tmp/project".to_string()),
                ..Default::default()
            });
            let pending = RwSignal::new(false);
            let status = RwSignal::new(None::<String>);
            let result = RwSignal::new(None::<PrdDiscoveryRecordDto>);
            let error = RwSignal::new(None::<MutationError>);
            prd_discovery_panel(
                board,
                Arc::new(BoardRefreshState::default()),
                pending,
                status,
                result,
                error,
            )
            .to_html()
        })
    }

    fn render_prd_result(record: PrdDiscoveryRecordDto) -> String {
        render_prd_result_with_pending(record, false)
    }

    fn render_prd_result_with_pending(
        record: PrdDiscoveryRecordDto,
        pending_value: bool,
    ) -> String {
        Owner::new().with(|| {
            let board = RwSignal::new(BoardData {
                project: Some("/tmp/project".to_string()),
                ..Default::default()
            });
            let pending = RwSignal::new(pending_value);
            let status = RwSignal::new(None::<String>);
            let result = RwSignal::new(None::<PrdDiscoveryRecordDto>);
            let error = RwSignal::new(None::<MutationError>);
            prd_discovery_result_view(
                record,
                pending,
                status,
                result,
                error,
                board,
                Arc::new(BoardRefreshState::default()),
            )
            .to_html()
        })
    }

    fn render_card(ticket: TicketSummary) -> String {
        Owner::new().with(move || {
            let board = RwSignal::new(BoardData::default());
            let detail = RwSignal::new(None);
            let message = RwSignal::new(None);
            card_view(
                ticket,
                board,
                Arc::new(BoardRefreshState::default()),
                detail,
                Arc::new(DetailRefreshState::default()),
                message,
            )
            .to_html()
        })
    }

    fn opening_tag<'a>(html: &'a str, marker: &str) -> &'a str {
        let at = html
            .find(marker)
            .unwrap_or_else(|| panic!("missing {marker:?} in {html}"));
        let start = html[..at].rfind('<').unwrap();
        let end = at + html[at..].find('>').unwrap();
        &html[start..=end]
    }

    #[test]
    fn prd_discovery_panel_ssr_markup_has_accept_list_label_and_controls() {
        let html = render_prd_panel();
        assert!(
            html.contains("data-testid=\"prd-discovery-panel\""),
            "{html}"
        );
        assert!(
            html.contains("data-testid=\"prd-discovery-files\""),
            "{html}"
        );
        assert!(
            html.contains("data-testid=\"prd-discovery-submit\""),
            "{html}"
        );
        assert!(html.contains("type=\"file\""), "{html}");
        assert!(html.contains("multiple"), "{html}");
        let accept = format!("accept=\"{PRD_DISCOVERY_ACCEPT}\"");
        assert!(html.contains(&accept), "missing {accept:?} in {html}");
        for extension in [
            ".md",
            ".markdown",
            ".pdf",
            ".docx",
            ".pptx",
            ".xlsx",
            ".drawio",
            ".html",
            ".htm",
            ".xhtml",
            ".xml",
        ] {
            assert!(
                PRD_DISCOVERY_ACCEPT
                    .split(',')
                    .any(|item| item == extension),
                "accept list is missing {extension}"
            );
        }
        assert!(html.contains("PRD documents"), "{html}");
        assert!(html.contains("for=\"prd-discovery-files\""), "{html}");
        assert!(html.contains("Run PRD discovery"), "{html}");
        assert!(html.contains("role=\"status\""), "{html}");
        assert!(html.contains("aria-live=\"polite\""), "{html}");
        assert!(html.contains("preview and verify"), "{html}");
        assert!(html.contains("before any tickets exist"), "{html}");
        assert!(
            html.contains("promoted automatically into idea tickets"),
            "{html}"
        );
        assert!(html.contains("evaluated work order"), "{html}");
        assert!(html.contains("batches of up to 32"), "{html}");
        assert!(html.contains("as earlier tickets finish"), "{html}");
        assert!(html.contains("configured active-ticket window"), "{html}");
        assert!(
            !html.contains("only the earliest unfinished ticket"),
            "{html}"
        );
        assert!(html.contains("no selection is required"), "{html}");
        assert!(
            html.contains("Related ideas are promoted together as a group"),
            "{html}"
        );
        assert!(html.contains("optional manual batch override"), "{html}");
        assert!(html.contains("max 32"), "{html}");
    }

    #[test]
    fn prd_discovery_panel_is_hidden_on_an_unbound_board_and_visible_when_bound() {
        let unbound =
            Owner::new().with(|| view! { <BoardIsland initial=BoardData::default() /> }.to_html());
        assert!(
            !unbound.contains("prd-discovery-files"),
            "unbound board must not render the PRD discovery panel: {unbound}"
        );
        assert!(!unbound.contains("prd-discovery-submit"), "{unbound}");

        let bound_initial = BoardData {
            project: Some("/tmp/project".to_string()),
            ..Default::default()
        };
        let bound = Owner::new().with(|| view! { <BoardIsland initial=bound_initial /> }.to_html());
        assert!(
            bound.contains("data-testid=\"prd-discovery-panel\""),
            "bound board must render the PRD discovery panel: {bound}"
        );
        assert!(
            bound.contains("data-testid=\"prd-discovery-files\""),
            "{bound}"
        );
    }

    #[test]
    fn auto_approve_toggle_reflects_persisted_state_when_bound() {
        let enabled_initial = BoardData {
            project: Some("/tmp/project".to_string()),
            auto_approve_proposals: true,
            ..Default::default()
        };
        let enabled =
            Owner::new().with(|| view! { <BoardIsland initial=enabled_initial /> }.to_html());
        assert!(
            enabled.contains("data-testid=\"auto-approve-toggle\""),
            "{enabled}"
        );
        assert!(enabled.contains("aria-pressed=\"true\""), "{enabled}");
        assert!(enabled.contains("Auto-approve proposals"), "{enabled}");
        assert!(
            enabled.contains("proposals are approved automatically"),
            "{enabled}"
        );

        let disabled_initial = BoardData {
            project: Some("/tmp/project".to_string()),
            auto_approve_proposals: false,
            ..Default::default()
        };
        let disabled =
            Owner::new().with(|| view! { <BoardIsland initial=disabled_initial /> }.to_html());
        assert!(
            disabled.contains("data-testid=\"auto-approve-toggle\""),
            "{disabled}"
        );
        assert!(disabled.contains("aria-pressed=\"false\""), "{disabled}");
        assert!(
            disabled.contains("proposals require human approval"),
            "{disabled}"
        );
    }

    #[test]
    fn auto_approve_toggle_is_hidden_when_no_project_is_bound() {
        let unbound =
            Owner::new().with(|| view! { <BoardIsland initial=BoardData::default() /> }.to_html());
        assert!(
            !unbound.contains("data-testid=\"auto-approve-toggle\""),
            "{unbound}"
        );
        assert!(!unbound.contains("Auto-approve proposals"), "{unbound}");
    }

    #[test]
    fn terminal_opt_out_toggle_reflects_default_enabled_and_persisted_opt_out() {
        let default_initial = BoardData {
            project: Some("/tmp/project".to_string()),
            terminal_enabled: true,
            terminal_opt_out: false,
            terminal_env_override: None,
            ..Default::default()
        };
        let default_html =
            Owner::new().with(|| view! { <BoardIsland initial=default_initial /> }.to_html());
        assert!(
            default_html.contains("data-testid=\"terminal-opt-out-setting\""),
            "{default_html}"
        );
        assert!(
            default_html.contains("data-testid=\"terminal-opt-out-toggle\""),
            "{default_html}"
        );
        assert!(
            default_html.contains("Host shell opt-out"),
            "{default_html}"
        );
        assert!(
            default_html.contains("aria-pressed=\"false\""),
            "{default_html}"
        );
        assert!(
            default_html.contains("Effective: enabled"),
            "{default_html}"
        );
        assert!(
            default_html.contains("enabled by default"),
            "{default_html}"
        );
        let default_button = opening_tag(&default_html, "data-testid=\"terminal-opt-out-toggle\"");
        assert!(
            !default_button.contains("disabled"),
            "no environment override leaves the toggle interactive: {default_button}"
        );

        let opted_out_initial = BoardData {
            project: Some("/tmp/project".to_string()),
            terminal_enabled: false,
            terminal_opt_out: true,
            terminal_env_override: None,
            ..Default::default()
        };
        let opted_out =
            Owner::new().with(|| view! { <BoardIsland initial=opted_out_initial /> }.to_html());
        assert!(opted_out.contains("aria-pressed=\"true\""), "{opted_out}");
        assert!(opted_out.contains("Effective: disabled"), "{opted_out}");
        assert!(
            opted_out.contains("persisted host shell opt-out is on"),
            "{opted_out}"
        );
        let opted_out_button = opening_tag(&opted_out, "data-testid=\"terminal-opt-out-toggle\"");
        assert!(
            !opted_out_button.contains("disabled"),
            "persisted opt-out remains togglable: {opted_out_button}"
        );
    }

    #[test]
    fn terminal_opt_out_toggle_is_disabled_and_explained_under_env_override() {
        for (override_value, effective, expected_override_text) in [
            (true, true, "UNICRON_TERMINAL=1 takes precedence"),
            (false, false, "UNICRON_TERMINAL=0 takes precedence"),
        ] {
            let initial = BoardData {
                project: Some("/tmp/project".to_string()),
                terminal_enabled: effective,
                terminal_opt_out: true,
                terminal_env_override: Some(override_value),
                ..Default::default()
            };
            let html = Owner::new().with(|| view! { <BoardIsland initial=initial /> }.to_html());
            assert!(
                html.contains("data-testid=\"terminal-opt-out-toggle\""),
                "{html}"
            );
            assert!(
                html.contains(expected_override_text),
                "override explanation missing for {override_value:?}: {html}"
            );
            assert!(html.contains("persisted opt-out is ignored"), "{html}");
            let button = opening_tag(&html, "data-testid=\"terminal-opt-out-toggle\"");
            assert!(
                button.contains("disabled"),
                "environment override locks the control for {override_value:?}: {button}"
            );
        }
    }

    #[test]
    fn terminal_opt_out_toggle_is_hidden_when_no_project_is_bound() {
        let unbound =
            Owner::new().with(|| view! { <BoardIsland initial=BoardData::default() /> }.to_html());
        assert!(
            !unbound.contains("data-testid=\"terminal-opt-out-toggle\""),
            "{unbound}"
        );
        assert!(!unbound.contains("Host shell opt-out"), "{unbound}");
    }

    #[test]
    fn prd_discovery_result_shows_verified_proof_sources_theorems_and_tickets() {
        let record = PrdDiscoveryRecordDto {
            discovery_id: "disc-1".to_string(),
            sources: vec![PrdDiscoverySourceDto {
                id: "src-1".to_string(),
                filename: "requirements.md".to_string(),
                format: "markdown".to_string(),
                sha256: "abc".to_string(),
                stored_path: "sources/requirements.md".to_string(),
                byte_len: 42,
            }],
            guideline_documents: vec!["vol-16-requirements-to-epics".to_string()],
            document_intents: vec![
                PrdDiscoveryIntentDto {
                    id: "src-1-i0".to_string(),
                    source_id: "src-1".to_string(),
                    locator: "line 1".to_string(),
                    statement: "The system SHALL search.".to_string(),
                },
                PrdDiscoveryIntentDto {
                    id: "src-1-i1".to_string(),
                    source_id: "src-1".to_string(),
                    locator: "line 2".to_string(),
                    statement: "The system SHALL filter.".to_string(),
                },
            ],
            ideas: vec![],
            groups: Vec::new(),
            proof: Some(PrdDiscoveryProofDto {
                verified: true,
                discovery_id: "disc-1".to_string(),
                theorems: vec![
                    "all_intents_covered".to_string(),
                    "coverage_complete".to_string(),
                ],
                ..Default::default()
            }),
            created_tickets: vec![PrdDiscoveryTicketDto {
                id: "tkt-9".to_string(),
                title: "Search requirements".to_string(),
                idea_id: "idea-1".to_string(),
                idea_ids: vec!["idea-1".to_string()],
                group_id: None,
            }],
        };
        let html = render_prd_result(record);
        assert!(
            html.contains("data-testid=\"prd-discovery-result\""),
            "{html}"
        );
        assert!(html.contains("data-proof-verified=\"true\""), "{html}");
        assert!(html.contains("requirements.md"), "{html}");
        assert!(html.contains("Source documents (1)"), "{html}");
        assert!(html.contains("prd-discovery-source-count"), "{html}");
        assert!(html.contains("prd-discovery-intent-count"), "{html}");
        assert!(html.contains("prd-discovery-idea-count"), "{html}");
        assert!(html.contains("Proof verified"), "{html}");
        assert!(html.contains("all_intents_covered"), "{html}");
        assert!(html.contains("coverage_complete"), "{html}");
        assert!(html.contains("Search requirements"), "{html}");
        assert!(html.contains("tkt-9"), "{html}");
        let promote = opening_tag(&html, "data-testid=\"prd-discovery-promote\"");
        assert!(promote.contains("disabled"), "{promote}");
    }

    #[test]
    fn prd_discovery_result_shows_selectable_candidates_and_promoted_state() {
        let record = PrdDiscoveryRecordDto {
            discovery_id: "disc-2".to_string(),
            ideas: vec![
                PrdDiscoveryIdeaDto {
                    id: "idea-1".to_string(),
                    title: "Search requirements".to_string(),
                    intent: "Search the catalog".to_string(),
                    covers: vec!["src-1-i0".to_string()],
                    acceptance: vec![],
                    work_order: 1,
                    work_stage: "foundation".to_string(),
                    work_rationale: "foundation stage (matched: schema, model)".to_string(),
                    group_id: None,
                },
                PrdDiscoveryIdeaDto {
                    id: "idea-2".to_string(),
                    title: "Filter results".to_string(),
                    intent: "Filter the catalog".to_string(),
                    covers: vec!["src-1-i1".to_string()],
                    acceptance: vec![],
                    work_order: 2,
                    work_stage: "core".to_string(),
                    work_rationale: "core stage (matched: search, filter)".to_string(),
                    group_id: None,
                },
                PrdDiscoveryIdeaDto {
                    id: "idea-3".to_string(),
                    title: "Export CSV".to_string(),
                    intent: "Export filtered rows".to_string(),
                    covers: vec!["src-1-i2".to_string()],
                    acceptance: vec![],
                    work_order: 3,
                    work_stage: "delivery".to_string(),
                    work_rationale: "delivery stage (matched: export)".to_string(),
                    group_id: None,
                },
            ],
            proof: Some(PrdDiscoveryProofDto {
                verified: true,
                discovery_id: "disc-2".to_string(),
                ..Default::default()
            }),
            created_tickets: vec![PrdDiscoveryTicketDto {
                id: "tkt-9".to_string(),
                title: "Search requirements".to_string(),
                idea_id: "idea-1".to_string(),
                idea_ids: vec!["idea-1".to_string()],
                group_id: None,
            }],
            ..Default::default()
        };
        let html = render_prd_result(record);
        assert!(
            html.contains("data-testid=\"prd-discovery-candidates\""),
            "{html}"
        );
        assert!(
            html.contains("data-testid=\"prd-discovery-groups-empty\""),
            "empty legacy groups render a clear empty state: {html}"
        );
        assert!(
            html.contains("No promotion groups are derived for this discovery"),
            "{html}"
        );
        assert!(html.contains("Idea candidates (3)"), "{html}");
        assert!(
            !html.contains("Select candidates to promote"),
            "default result must not present manual selection as required: {html}"
        );
        let progress = opening_tag(&html, "data-testid=\"prd-discovery-progress\"");
        assert!(progress.contains("data-promoted=\"1\""), "{progress}");
        assert!(progress.contains("data-total=\"3\""), "{progress}");
        assert!(progress.contains("data-remaining=\"2\""), "{progress}");
        assert!(
            html.contains("Promoted 1 of 3 candidates; 2 remaining."),
            "{html}"
        );
        assert!(
            html.contains(
                "Automatic promotion continues in evaluated work order in batches of up to 32 as earlier tickets finish"
            ),
            "{html}"
        );
        assert!(html.contains("configured active-ticket window"), "{html}");
        assert!(html.contains("no selection is needed"), "{html}");
        let details = opening_tag(&html, "data-testid=\"prd-discovery-manual-override\"");
        assert!(details.starts_with("<details"), "{details}");
        assert!(!details.contains(" open"), "{details}");
        assert!(
            html.contains("Optional manual batch override (max 32)"),
            "{html}"
        );
        assert!(
            html.contains("Select candidates for the manual batch (0 selected, max 32)"),
            "{html}"
        );
        let details_at = html
            .find("data-testid=\"prd-discovery-manual-override\"")
            .unwrap();
        let checkbox_at = html
            .find("data-testid=\"prd-discovery-candidate-checkbox\"")
            .unwrap_or_else(|| panic!("missing manual checkbox in {html}"));
        assert!(
            details_at < checkbox_at,
            "manual checkboxes must live inside the collapsed override: {html}"
        );
        assert!(
            html.contains("data-testid=\"prd-discovery-candidate-checkbox\""),
            "{html}"
        );
        assert!(html.contains("Filter results"), "{html}");
        assert!(html.contains("idea-2"), "{html}");
        assert!(html.contains("Promote selected ideas"), "{html}");
        let promote = opening_tag(&html, "data-testid=\"prd-discovery-promote\"");
        assert!(promote.contains("disabled"), "{promote}");

        let candidate_blocks: Vec<&str> = html
            .split("<li")
            .filter(|block| block.contains("data-testid=\"prd-discovery-candidate\""))
            .collect();
        let promoted = candidate_blocks
            .iter()
            .find(|block| block.contains("data-idea-id=\"idea-1\""))
            .unwrap_or_else(|| panic!("missing promoted candidate in {html}"));
        assert!(promoted.contains("data-promoted=\"true\""), "{promoted}");
        assert!(promoted.contains("Promoted"), "{promoted}");
        assert!(promoted.contains("tkt-9"), "{promoted}");
        assert!(
            !promoted.contains("prd-discovery-candidate-checkbox"),
            "visible candidate row must not carry manual checkbox: {promoted}"
        );
        assert!(promoted.contains("#1"), "{promoted}");
        assert!(
            promoted.contains("data-testid=\"prd-discovery-candidate-rank\""),
            "{promoted}"
        );
        assert!(
            promoted.contains("data-testid=\"prd-discovery-candidate-stage\""),
            "{promoted}"
        );
        assert!(promoted.contains("data-stage=\"foundation\""), "{promoted}");
        assert!(
            promoted.contains("title=\"foundation stage (matched: schema, model)\""),
            "{promoted}"
        );

        let selectable = candidate_blocks
            .iter()
            .find(|block| block.contains("data-idea-id=\"idea-2\""))
            .unwrap_or_else(|| panic!("missing selectable candidate in {html}"));
        assert!(
            selectable.contains("data-promoted=\"false\""),
            "{selectable}"
        );
        assert!(selectable.contains("#2"), "{selectable}");
        assert!(selectable.contains("data-stage=\"core\""), "{selectable}");
        assert!(
            selectable.contains("title=\"core stage (matched: search, filter)\""),
            "{selectable}"
        );

        let manual_blocks: Vec<&str> = html
            .split("<li")
            .filter(|block| block.contains("data-testid=\"prd-discovery-manual-candidate\""))
            .collect();
        let manual_promoted = manual_blocks
            .iter()
            .find(|block| block.contains("data-idea-id=\"idea-1\""))
            .unwrap_or_else(|| panic!("missing promoted manual candidate in {html}"));
        assert!(
            manual_promoted.contains("data-promoted=\"true\""),
            "{manual_promoted}"
        );
        assert!(
            manual_promoted.contains("data-testid=\"prd-discovery-candidate-checkbox\""),
            "{manual_promoted}"
        );
        assert!(manual_promoted.contains("disabled"), "{manual_promoted}");

        let manual_selectable = manual_blocks
            .iter()
            .find(|block| block.contains("data-idea-id=\"idea-2\""))
            .unwrap_or_else(|| panic!("missing selectable manual candidate in {html}"));
        assert!(
            manual_selectable.contains("data-promoted=\"false\""),
            "{manual_selectable}"
        );
        assert!(
            manual_selectable.contains("data-testid=\"prd-discovery-candidate-checkbox\""),
            "{manual_selectable}"
        );
        assert!(
            !manual_selectable.contains("disabled"),
            "{manual_selectable}"
        );
    }

    #[test]
    fn prd_discovery_result_delete_controls_only_for_unpromoted_candidates() {
        let record = PrdDiscoveryRecordDto {
            discovery_id: "disc-delete".to_string(),
            ideas: vec![
                PrdDiscoveryIdeaDto {
                    id: "idea-1".to_string(),
                    title: "Search requirements".to_string(),
                    intent: "Search the catalog".to_string(),
                    covers: vec!["src-1-i0".to_string()],
                    acceptance: vec![],
                    work_order: 1,
                    work_stage: "foundation".to_string(),
                    work_rationale: "foundation stage".to_string(),
                    group_id: None,
                },
                PrdDiscoveryIdeaDto {
                    id: "idea-2".to_string(),
                    title: "Filter results".to_string(),
                    intent: "Filter the catalog".to_string(),
                    covers: vec!["src-1-i1".to_string()],
                    acceptance: vec![],
                    work_order: 2,
                    work_stage: "core".to_string(),
                    work_rationale: "core stage".to_string(),
                    group_id: None,
                },
            ],
            proof: Some(PrdDiscoveryProofDto {
                verified: true,
                discovery_id: "disc-delete".to_string(),
                ..Default::default()
            }),
            created_tickets: vec![PrdDiscoveryTicketDto {
                id: "tkt-1".to_string(),
                title: "Search requirements".to_string(),
                idea_id: "idea-1".to_string(),
                idea_ids: vec!["idea-1".to_string()],
                group_id: None,
            }],
            ..Default::default()
        };
        let html = render_prd_result(record.clone());
        let candidate_blocks: Vec<&str> = html
            .split("<li")
            .filter(|block| block.contains("data-testid=\"prd-discovery-candidate\""))
            .collect();
        let promoted = candidate_blocks
            .iter()
            .find(|block| block.contains("data-idea-id=\"idea-1\""))
            .unwrap_or_else(|| panic!("missing promoted candidate in {html}"));
        assert!(
            !promoted.contains("data-testid=\"prd-discovery-candidate-delete\""),
            "promoted candidate must not offer deletion: {promoted}"
        );

        let unpromoted = candidate_blocks
            .iter()
            .find(|block| block.contains("data-idea-id=\"idea-2\""))
            .unwrap_or_else(|| panic!("missing unpromoted candidate in {html}"));
        assert!(
            unpromoted.contains("data-testid=\"prd-discovery-candidate-delete\""),
            "unpromoted candidate must offer deletion: {unpromoted}"
        );
        let delete_button =
            opening_tag(unpromoted, "data-testid=\"prd-discovery-candidate-delete\"");
        assert!(delete_button.contains("type=\"button\""), "{delete_button}");
        assert!(
            delete_button.contains("data-idea-id=\"idea-2\""),
            "{delete_button}"
        );
        assert!(
            delete_button.contains("aria-label=\"Delete intent Filter results\""),
            "{delete_button}"
        );
        assert!(!delete_button.contains("disabled"), "{delete_button}");
        assert!(unpromoted.contains(">Delete</button>"), "{unpromoted}");
        assert_eq!(
            html.matches("data-testid=\"prd-discovery-candidate-delete\"")
                .count(),
            1,
            "exactly one delete control should render for the single unpromoted candidate: {html}"
        );

        let pending_html = render_prd_result_with_pending(record.clone(), true);
        let pending_delete = opening_tag(
            &pending_html,
            "data-testid=\"prd-discovery-candidate-delete\"",
        );
        assert!(
            pending_delete.contains("disabled"),
            "delete control must be disabled while pending: {pending_delete}"
        );

        let mut unverified = record;
        unverified.proof.as_mut().unwrap().verified = false;
        let unverified_html = render_prd_result(unverified);
        let unverified_delete = opening_tag(
            &unverified_html,
            "data-testid=\"prd-discovery-candidate-delete\"",
        );
        assert!(
            unverified_delete.contains("disabled"),
            "delete control must be disabled for an unverified record: {unverified_delete}"
        );
    }

    #[test]
    fn prd_discovery_result_renders_groups_grouped_tickets_and_group_selection_copy() {
        let group_one = PrdDiscoveryGroupDto {
            id: "group-1".to_string(),
            title: "Implement player movement and collision rules".to_string(),
            idea_ids: vec!["idea-1".to_string(), "idea-2".to_string()],
            covers: vec!["src-1-i0".to_string(), "src-1-i1".to_string()],
            intents: vec![
                "The system SHALL implement movement rules.".to_string(),
                "The system SHALL implement collision detection.".to_string(),
            ],
            acceptance: vec![
                "satisfies movement".to_string(),
                "satisfies collision".to_string(),
            ],
            work_order: 1,
            work_stage: "core".to_string(),
            work_rationale: "core stage (matched: movement, collision)".to_string(),
        };
        let group_two = PrdDiscoveryGroupDto {
            id: "group-2".to_string(),
            title: "Export CSV reports".to_string(),
            idea_ids: vec!["idea-3".to_string()],
            covers: vec!["src-1-i2".to_string()],
            intents: vec!["The system SHALL export CSV reports.".to_string()],
            acceptance: vec!["satisfies export".to_string()],
            work_order: 2,
            work_stage: "delivery".to_string(),
            work_rationale: "delivery stage (matched: export)".to_string(),
        };
        let record = PrdDiscoveryRecordDto {
            discovery_id: "disc-grouped".to_string(),
            ideas: vec![
                PrdDiscoveryIdeaDto {
                    id: "idea-1".to_string(),
                    title: "Implement player movement and collision rules".to_string(),
                    intent: "The system SHALL implement movement rules.".to_string(),
                    covers: vec!["src-1-i0".to_string()],
                    acceptance: vec!["satisfies movement".to_string()],
                    work_order: 1,
                    work_stage: "core".to_string(),
                    work_rationale: "core stage (matched: movement, collision)".to_string(),
                    group_id: Some("group-1".to_string()),
                },
                PrdDiscoveryIdeaDto {
                    id: "idea-2".to_string(),
                    title: "Implement player movement and collision detection".to_string(),
                    intent: "The system SHALL implement collision detection.".to_string(),
                    covers: vec!["src-1-i1".to_string()],
                    acceptance: vec!["satisfies collision".to_string()],
                    work_order: 2,
                    work_stage: "core".to_string(),
                    work_rationale: "core stage (matched: movement, collision)".to_string(),
                    group_id: Some("group-1".to_string()),
                },
                PrdDiscoveryIdeaDto {
                    id: "idea-3".to_string(),
                    title: "Export CSV reports".to_string(),
                    intent: "The system SHALL export CSV reports.".to_string(),
                    covers: vec!["src-1-i2".to_string()],
                    acceptance: vec!["satisfies export".to_string()],
                    work_order: 3,
                    work_stage: "delivery".to_string(),
                    work_rationale: "delivery stage (matched: export)".to_string(),
                    group_id: Some("group-2".to_string()),
                },
            ],
            groups: vec![group_one, group_two],
            proof: Some(PrdDiscoveryProofDto {
                verified: true,
                discovery_id: "disc-grouped".to_string(),
                theorems: vec!["coverage_complete".to_string()],
                ..Default::default()
            }),
            created_tickets: vec![PrdDiscoveryTicketDto {
                id: "tkt-group".to_string(),
                title: "Implement player movement and collision rules".to_string(),
                idea_id: "idea-1".to_string(),
                idea_ids: vec!["idea-1".to_string(), "idea-2".to_string()],
                group_id: Some("group-1".to_string()),
            }],
            ..Default::default()
        };
        let html = render_prd_result(record);
        assert!(html.contains("Promotion groups (2)"), "{html}");
        assert!(
            html.contains("data-testid=\"prd-discovery-group-count\">2<"),
            "{html}"
        );
        assert!(
            html.contains("data-testid=\"prd-discovery-groups\""),
            "{html}"
        );
        let group_blocks: Vec<&str> = html
            .split("<li")
            .filter(|block| block.contains("data-testid=\"prd-discovery-group\""))
            .collect();
        let group_one_block = group_blocks
            .iter()
            .find(|block| block.contains("data-group-id=\"group-1\""))
            .unwrap_or_else(|| panic!("missing group-1 block in {html}"));
        assert!(
            group_one_block.contains("data-idea-count=\"2\""),
            "{group_one_block}"
        );
        assert!(
            group_one_block.contains("data-promoted=\"true\""),
            "{group_one_block}"
        );
        assert!(
            group_one_block.contains("2 member idea(s)"),
            "{group_one_block}"
        );
        assert!(
            group_one_block.contains("2 intent(s), 2 source reference(s): idea-1, idea-2"),
            "{group_one_block}"
        );
        let group_two_block = group_blocks
            .iter()
            .find(|block| block.contains("data-group-id=\"group-2\""))
            .unwrap_or_else(|| panic!("missing group-2 block in {html}"));
        assert!(
            group_two_block.contains("data-promoted=\"false\""),
            "{group_two_block}"
        );

        let candidate_blocks: Vec<&str> = html
            .split("<li")
            .filter(|block| block.contains("data-testid=\"prd-discovery-candidate\""))
            .collect();
        for idea_id in ["idea-1", "idea-2"] {
            let block = candidate_blocks
                .iter()
                .find(|block| block.contains(&format!("data-idea-id=\"{idea_id}\"")))
                .unwrap_or_else(|| panic!("missing {idea_id} candidate in {html}"));
            assert!(block.contains("data-promoted=\"true\""), "{block}");
            assert!(block.contains("data-group-id=\"group-1\""), "{block}");
            assert!(
                block.contains("data-testid=\"prd-discovery-candidate-group\""),
                "{block}"
            );
            assert!(block.contains("tkt-group"), "{block}");
        }
        let unpromoted = candidate_blocks
            .iter()
            .find(|block| block.contains("data-idea-id=\"idea-3\""))
            .unwrap_or_else(|| panic!("missing idea-3 candidate in {html}"));
        assert!(
            unpromoted.contains("data-promoted=\"false\""),
            "{unpromoted}"
        );
        assert!(
            unpromoted.contains("data-group-id=\"group-2\""),
            "{unpromoted}"
        );

        let progress = opening_tag(&html, "data-testid=\"prd-discovery-progress\"");
        assert!(progress.contains("data-promoted=\"2\""), "{progress}");
        assert!(progress.contains("data-total=\"3\""), "{progress}");
        assert!(progress.contains("data-remaining=\"1\""), "{progress}");
        assert!(
            html.contains("Promoted 2 of 3 candidates; 1 remaining."),
            "{html}"
        );
        assert!(html.contains("Promoted 1 of 2 promotion groups"), "{html}");

        let ticket_block = html
            .split("<li")
            .find(|block| block.contains("data-testid=\"prd-discovery-ticket\""))
            .unwrap_or_else(|| panic!("missing grouped ticket in {html}"));
        assert!(
            ticket_block.contains("data-group-id=\"group-1\""),
            "{ticket_block}"
        );
        assert!(
            ticket_block.contains("data-idea-count=\"2\""),
            "{ticket_block}"
        );
        assert!(
            ticket_block.contains("data-testid=\"prd-discovery-ticket-group\""),
            "{ticket_block}"
        );
        assert!(ticket_block.contains("2 idea(s)"), "{ticket_block}");
        assert!(ticket_block.contains("idea-1, idea-2"), "{ticket_block}");

        assert!(
            html.contains("selecting one member promotes its whole group"),
            "{html}"
        );
        assert!(
            html.contains("Select candidates for the manual batch (0 selected, max 32)"),
            "{html}"
        );
        assert!(
            html.contains("data-testid=\"prd-discovery-candidate-checkbox\""),
            "{html}"
        );
    }

    #[test]
    fn ticket_card_shows_work_order_rank_only_when_present() {
        let ranked = TicketSummary {
            id: "tkt-1".to_string(),
            title: "Ordered ticket".to_string(),
            status: "ready".to_string(),
            work_order: Some(2),
            ..Default::default()
        };
        let html = render_card(ranked);
        assert!(html.contains("data-ticket-id=\"tkt-1\""), "{html}");
        assert!(html.contains("Ordered ticket"), "{html}");
        assert!(html.contains("data-testid=\"card-work-order\""), "{html}");
        assert!(html.contains("#2"), "{html}");
        assert!(html.contains("title=\"Execution order #2\""), "{html}");

        let unranked = TicketSummary {
            id: "tkt-2".to_string(),
            title: "Unranked ticket".to_string(),
            status: "ready".to_string(),
            work_order: None,
            ..Default::default()
        };
        let html = render_card(unranked);
        assert!(html.contains("data-ticket-id=\"tkt-2\""), "{html}");
        assert!(!html.contains("data-testid=\"card-work-order\""), "{html}");
        assert!(!html.contains("Execution order"), "{html}");
    }

    fn prd_refresh_record() -> PrdDiscoveryRecordDto {
        PrdDiscoveryRecordDto {
            discovery_id: "disc-refresh".to_string(),
            document_intents: vec![PrdDiscoveryIntentDto {
                id: "src-1-i0".to_string(),
                source_id: "src-1".to_string(),
                locator: "line 1".to_string(),
                statement: "The system SHALL search.".to_string(),
            }],
            proof: Some(PrdDiscoveryProofDto {
                verified: true,
                discovery_id: "disc-refresh".to_string(),
                theorems: vec!["all_intents_covered".to_string()],
                ..Default::default()
            }),
            created_tickets: vec![PrdDiscoveryTicketDto {
                id: "tkt-1".to_string(),
                title: "Search requirements".to_string(),
                idea_id: "idea-1".to_string(),
                idea_ids: vec!["idea-1".to_string()],
                group_id: None,
            }],
            ..Default::default()
        }
    }

    #[test]
    fn prd_refresh_skips_identical_record() {
        let current = prd_refresh_record();
        let updated = current.clone();
        assert!(!should_apply_prd_refresh(
            Some(&current),
            &updated,
            "disc-refresh"
        ));
    }

    #[test]
    fn prd_refresh_applies_changed_tickets_proof_or_intents() {
        let current = prd_refresh_record();

        let mut more_tickets = current.clone();
        more_tickets.created_tickets.push(PrdDiscoveryTicketDto {
            id: "tkt-2".to_string(),
            title: "Filter requirements".to_string(),
            idea_id: "idea-2".to_string(),
            idea_ids: vec!["idea-2".to_string()],
            group_id: None,
        });
        assert!(should_apply_prd_refresh(
            Some(&current),
            &more_tickets,
            "disc-refresh"
        ));

        let mut changed_proof = current.clone();
        changed_proof
            .proof
            .as_mut()
            .unwrap()
            .theorems
            .push("coverage_complete".to_string());
        assert!(should_apply_prd_refresh(
            Some(&current),
            &changed_proof,
            "disc-refresh"
        ));

        let mut changed_intents = current.clone();
        changed_intents.document_intents[0].statement = "The system SHALL filter.".to_string();
        assert!(should_apply_prd_refresh(
            Some(&current),
            &changed_intents,
            "disc-refresh"
        ));
    }

    #[test]
    fn prd_refresh_rejects_regressing_ticket_count() {
        let current = prd_refresh_record();
        let mut updated = current.clone();
        updated.created_tickets.clear();
        assert!(!should_apply_prd_refresh(
            Some(&current),
            &updated,
            "disc-refresh"
        ));
    }

    #[test]
    fn prd_refresh_rejects_different_discovery_id() {
        let current = prd_refresh_record();
        let mut updated = current.clone();
        updated.created_tickets.push(PrdDiscoveryTicketDto {
            id: "tkt-2".to_string(),
            title: "Filter requirements".to_string(),
            idea_id: "idea-2".to_string(),
            idea_ids: vec!["idea-2".to_string()],
            group_id: None,
        });
        assert!(!should_apply_prd_refresh(
            Some(&current),
            &updated,
            "disc-other"
        ));
    }

    #[test]
    fn prd_refresh_requires_current_record() {
        let updated = prd_refresh_record();
        assert!(!should_apply_prd_refresh(None, &updated, "disc-refresh"));
    }

    #[test]
    fn prd_discovery_unverified_proof_disables_promotion_controls() {
        let record = PrdDiscoveryRecordDto {
            discovery_id: "disc-3".to_string(),
            ideas: vec![PrdDiscoveryIdeaDto {
                id: "idea-1".to_string(),
                title: "Search requirements".to_string(),
                intent: "Search the catalog".to_string(),
                covers: vec!["src-1-i0".to_string()],
                acceptance: vec![],
                ..Default::default()
            }],
            proof: Some(PrdDiscoveryProofDto {
                verified: false,
                discovery_id: "disc-3".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        };
        let html = render_prd_result(record);
        assert!(html.contains("Proof not verified"), "{html}");
        assert!(
            html.contains("Automatic promotion starts after the proof is verified."),
            "{html}"
        );
        let promote = opening_tag(&html, "data-testid=\"prd-discovery-promote\"");
        assert!(promote.contains("disabled"), "{promote}");
        let candidate = html
            .split("<li")
            .find(|block| {
                block.contains("data-testid=\"prd-discovery-manual-candidate\"")
                    && block.contains("data-idea-id=\"idea-1\"")
            })
            .unwrap_or_else(|| panic!("missing manual candidate in {html}"));
        assert!(
            candidate.contains("data-testid=\"prd-discovery-candidate-checkbox\""),
            "{candidate}"
        );
        assert!(candidate.contains("disabled"), "{candidate}");
        assert!(
            html.contains("Promotion is disabled until the proof is verified."),
            "{html}"
        );
        let details = opening_tag(&html, "data-testid=\"prd-discovery-manual-override\"");
        assert!(details.starts_with("<details"), "{details}");
        assert!(!details.contains(" open"), "{details}");
    }

    #[test]
    fn prd_discovery_refusal_shows_server_message_and_unmet_criteria() {
        let error = MutationError::new("gate_refused", "PRD coverage proof did not verify")
            .with_gate("prd_discovery")
            .with_unmet_criteria(vec![
                "document intent src-1-i0 is not covered".to_string(),
                "coverage proof failed".to_string(),
            ]);
        let html = Owner::new().with(|| prd_discovery_error_view(error).to_html());
        assert!(
            html.contains("data-testid=\"prd-discovery-error\""),
            "{html}"
        );
        assert!(html.contains("role=\"alert\""), "{html}");
        assert!(html.contains("PRD coverage proof did not verify"), "{html}");
        assert!(html.contains("Gate: prd_discovery"), "{html}");
        assert!(html.contains("Unmet criteria"), "{html}");
        assert!(
            html.contains("document intent src-1-i0 is not covered"),
            "{html}"
        );
        assert!(html.contains("coverage proof failed"), "{html}");
    }
    #[test]
    fn browser_verification_view_renders_outstanding_executed_and_human_states() {
        let outstanding =
            Owner::new().with(|| browser_verification_view(true, false, None).to_html());
        assert!(
            outstanding.contains("data-state=\"outstanding_manual_smoke\""),
            "{outstanding}"
        );
        assert!(
            outstanding.contains("outstanding manual smoke"),
            "{outstanding}"
        );
        assert!(outstanding.contains("not satisfied"), "{outstanding}");

        let executed = Owner::new().with(|| browser_verification_view(true, true, None).to_html());
        assert!(
            executed.contains("data-state=\"executed_browser_e2e\""),
            "{executed}"
        );
        assert!(
            executed.contains("executed browser E2E passed"),
            "{executed}"
        );

        let manual = Owner::new().with(|| {
            browser_verification_view(
                true,
                false,
                Some(BrowserVerificationDto {
                    status: "manual_smoke_passed".to_string(),
                    actor: "alice".to_string(),
                    recorded_at: "2026-12-29T00:00:00+00:00".to_string(),
                    summary: "clicked through the login flow".to_string(),
                    evidence_path: Some("openspec/changes/x/evidence/manual-smoke.md".to_string()),
                    waiver_reason: None,
                }),
            )
            .to_html()
        });
        for expected in [
            "data-state=\"manual_smoke_passed\"",
            "manual smoke passed",
            "alice",
            "clicked through the login flow",
            "Evidence: openspec/changes/x/evidence/manual-smoke.md",
        ] {
            assert!(
                manual.contains(expected),
                "missing {expected:?} in {manual}"
            );
        }
        assert!(!manual.contains("Waiver reason:"), "{manual}");

        let waived = Owner::new().with(|| {
            browser_verification_view(
                true,
                false,
                Some(BrowserVerificationDto {
                    status: "waived".to_string(),
                    actor: "bob".to_string(),
                    recorded_at: "2026-12-29T00:00:01+00:00".to_string(),
                    summary: "approved waiver".to_string(),
                    evidence_path: None,
                    waiver_reason: Some("staging-only environment".to_string()),
                }),
            )
            .to_html()
        });
        for expected in [
            "data-state=\"waived\"",
            "waived",
            "bob",
            "approved waiver",
            "Waiver reason: staging-only environment",
        ] {
            assert!(
                waived.contains(expected),
                "missing {expected:?} in {waived}"
            );
        }
    }

    #[test]
    fn browser_verification_hidden_for_non_browser_tickets_and_plan_fallback() {
        let html = Owner::new().with(|| browser_verification_view(false, true, None).to_html());
        assert!(!html.contains("Browser verification"), "{html}");

        let plan_browser = VerificationPlanDto {
            browser_facing: Some(true),
            ..Default::default()
        };
        let plan_non_browser = VerificationPlanDto {
            browser_facing: Some(false),
            ..Default::default()
        };
        let plan_legacy = VerificationPlanDto::default();
        assert!(ticket_browser_facing(Some(&plan_browser), false));
        assert!(!ticket_browser_facing(Some(&plan_non_browser), true));
        assert!(!ticket_browser_facing(Some(&plan_legacy), false));
        assert!(ticket_browser_facing(Some(&plan_legacy), true));
        assert!(ticket_browser_facing(None, true));
        assert!(!ticket_browser_facing(None, false));
    }

    #[test]
    fn environment_preflight_view_renders_summary_tools_and_blockers() {
        let preflight = EnvironmentPreflightDto {
            schema: "1".to_string(),
            environment: "linux container with rust and node".to_string(),
            tools: vec![
                ProbedExecutableDto {
                    name: "cargo".to_string(),
                    available: true,
                    path: Some("/usr/bin/cargo".to_string()),
                    version: Some("1.97.0".to_string()),
                    probe_command: "cargo --version".to_string(),
                    exit_code: Some(0),
                    probe_output: None,
                },
                ProbedExecutableDto {
                    name: "playwright".to_string(),
                    available: false,
                    path: None,
                    version: None,
                    probe_command: "playwright --version".to_string(),
                    exit_code: Some(127),
                    probe_output: Some("not found".to_string()),
                },
            ],
            missing_required: vec!["playwright".to_string()],
        };
        let html = Owner::new().with(|| environment_preflight_view(preflight).to_html());
        for expected in [
            "Environment preflight",
            "Schema 1",
            "linux container with rust and node",
            "cargo",
            "available",
            "probe: cargo --version",
            "exit 0",
            "1.97.0",
            "/usr/bin/cargo",
            "playwright",
            "unavailable",
            "not found",
            "data-available=\"true\"",
            "data-available=\"false\"",
            "preflight-blockers",
            "Missing required executables: playwright",
        ] {
            assert!(html.contains(expected), "missing {expected:?} in {html}");
        }

        let clean = EnvironmentPreflightDto {
            schema: "1".to_string(),
            environment: "clean environment".to_string(),
            tools: vec![ProbedExecutableDto {
                name: "cargo".to_string(),
                available: true,
                path: Some("/usr/bin/cargo".to_string()),
                version: Some("1.97.0".to_string()),
                probe_command: "cargo --version".to_string(),
                exit_code: Some(0),
                probe_output: None,
            }],
            missing_required: Vec::new(),
        };
        let clean_html = Owner::new().with(|| environment_preflight_view(clean).to_html());
        assert!(!clean_html.contains("preflight-blockers"), "{clean_html}");
        assert!(
            !clean_html.contains("Missing required executables"),
            "{clean_html}"
        );
    }

    #[test]
    fn test_results_view_keeps_host_and_browser_e2e_distinct_with_residual_risk() {
        let results = TestResultsDto {
            unit: None,
            integration: None,
            host_e2e: Some(SuiteResultDto {
                passed: true,
                summary: "host harness passed".to_string(),
                output_ref: Some("evidence/host.log".to_string()),
                status: "executed".to_string(),
                evidence: vec!["tests/host.rs".to_string()],
                residual_risk: None,
                browser_engine: None,
                browser_runner_evidence: None,
            }),
            e2e: Some(SuiteResultDto {
                passed: true,
                summary: "browser scenarios passed".to_string(),
                output_ref: Some("evidence/browser.log".to_string()),
                status: "executed".to_string(),
                evidence: vec!["tests/browser.rs".to_string()],
                residual_risk: Some("visual check pending".to_string()),
                browser_engine: Some("chromium".to_string()),
                browser_runner_evidence: Some("evidence/browser-runner.log".to_string()),
            }),
            residual_risk: Some("manual visual check pending".to_string()),
        };
        let html = Owner::new().with(|| test_results_view(results).to_html());
        for expected in [
            "Test results",
            "host E2E",
            "browser E2E",
            "host harness passed",
            "browser scenarios passed",
            "data-status=\"executed\"",
            "Browser engine: chromium",
            "Browser runner evidence: evidence/browser-runner.log",
            "Residual risk: ",
            "visual check pending",
            "manual visual check pending",
        ] {
            assert!(html.contains(expected), "missing {expected:?} in {html}");
        }
        assert!(html.contains("suite-residual-risk"), "{html}");
        assert!(html.contains("test-results-residual-risk"), "{html}");
        assert_eq!(html.matches("host E2E").count(), 1, "{html}");
        assert_eq!(html.matches("browser E2E").count(), 1, "{html}");
    }

    #[test]
    fn verification_plan_view_renders_browser_facing_and_distinct_planned_suites() {
        let plan = VerificationPlanDto {
            browser_facing: Some(true),
            unit: None,
            integration: None,
            host_e2e: Some(PlannedSuiteDto {
                command: "cargo test --test host".to_string(),
                runnable: true,
                evidence: "host plan cites environment-preflight.json".to_string(),
                test_paths: vec!["tests/host.rs".to_string()],
            }),
            e2e: Some(PlannedSuiteDto {
                command: "cargo test --test browser".to_string(),
                runnable: true,
                evidence: "browser plan cites environment-preflight.json".to_string(),
                test_paths: vec!["tests/browser.rs".to_string()],
            }),
            environment: "linux container with rust".to_string(),
        };
        let html = Owner::new().with(|| verification_plan_view(plan).to_html());
        for expected in [
            "Verification plan",
            "browser-facing",
            "host E2E",
            "browser E2E",
            "cargo test --test host",
            "cargo test --test browser",
            "runnable",
            "Environment: ",
            "linux container with rust",
        ] {
            assert!(html.contains(expected), "missing {expected:?} in {html}");
        }

        let non_browser = VerificationPlanDto {
            browser_facing: Some(false),
            ..Default::default()
        };
        let non_browser_html = Owner::new().with(|| verification_plan_view(non_browser).to_html());
        assert!(
            non_browser_html.contains("non-browser"),
            "{non_browser_html}"
        );
    }

    #[test]
    fn intent_proof_view_labels_evidence_binding_proof() {
        let proof = IntentProofDto {
            verified: true,
            change_id: "add-dashboard".to_string(),
            claims: vec![IntentClaimDto {
                id: "claim-1".to_string(),
                outcome_id: "outcome-1".to_string(),
                statement: "The dashboard renders.".to_string(),
                theorem: "dashboard_holds".to_string(),
                artifacts: vec![ProofArtifactDto {
                    path: "openspec/changes/add-dashboard/proposal.md".to_string(),
                    kind: "proposal".to_string(),
                    sha256: "aa".repeat(32),
                }],
                required_suites: vec!["unit".to_string()],
            }],
            proposal_sha256: Some("aa".repeat(32)),
            error: None,
            lean_version: Some("Lean 4".to_string()),
            output: None,
            proof_kind: "evidence_binding".to_string(),
        };
        let html = Owner::new().with(|| intent_proof_view(proof).to_html());
        for expected in [
            "Intent proof",
            "verified",
            "add-dashboard",
            "evidence-binding proof",
            "not a behavioral proof",
            "manifest metadata, artifact digests, and suite records only",
            "data-proof-kind=\"evidence_binding\"",
            "dashboard_holds",
        ] {
            assert!(html.contains(expected), "missing {expected:?} in {html}");
        }

        let legacy = IntentProofDto {
            verified: false,
            change_id: "legacy".to_string(),
            claims: Vec::new(),
            proposal_sha256: None,
            error: Some("legacy proof failed".to_string()),
            lean_version: None,
            output: None,
            proof_kind: String::new(),
        };
        let legacy_html = Owner::new().with(|| intent_proof_view(legacy).to_html());
        assert!(
            legacy_html.contains("evidence-binding proof"),
            "{legacy_html}"
        );
        assert!(legacy_html.contains("legacy proof failed"), "{legacy_html}");
    }

    #[test]
    fn compact_audit_renders_bundle_memory_attestations_and_warnings() {
        let audit = BestPracticesAuditInfo {
            role: "implementer".to_string(),
            outcome: "completed".to_string(),
            needed: Some(true),
            needfulness_reason: None,
            task_model: Some("litellm/deepseek-ai/DeepSeek-V4-Flash#high".to_string()),
            task_effort: Some("high".to_string()),
            selection_model: None,
            selection_effort: None,
            bundle_fingerprint: Some("sha256:manifest-fp".to_string()),
            bundle_manifest: Some("bundles.json".to_string()),
            memory_version: Some("sha256:memory-fp".to_string()),
            memory_path: Some(".unicron/memory/implementer.md".to_string()),
            memory_reused: false,
            memory_rebuilt: true,
            base_memory_path: Some(".unicron/memory/base.md".to_string()),
            base_memory_reused: true,
            base_memory_rebuilt: false,
            role_memory_path: Some(".unicron/memory/implementer.md".to_string()),
            role_memory_reused: false,
            role_memory_rebuilt: true,
            compact_attestations: vec![
                CompactAttestationInfo {
                    piece_id: "vol-01-code#1-1-clarity".to_string(),
                    status: "applied".to_string(),
                    detail: Some("added focused tests".to_string()),
                },
                CompactAttestationInfo {
                    piece_id: "vol-01-code#2-3-tests".to_string(),
                    status: "waived".to_string(),
                    detail: Some("covered by integration harness".to_string()),
                },
            ],
            compact_attestation_warnings: vec![
                AttestationWarningInfo {
                    kind: "unknown_id".to_string(),
                    piece_id: Some("unknown#1".to_string()),
                    message: "unknown piece id".to_string(),
                    line: None,
                },
                AttestationWarningInfo {
                    kind: "duplicate_id".to_string(),
                    piece_id: Some("vol-01-code#1-1-clarity".to_string()),
                    message: "duplicate line".to_string(),
                    line: None,
                },
                AttestationWarningInfo {
                    kind: "malformed".to_string(),
                    piece_id: None,
                    message: "malformed attestation".to_string(),
                    line: Some("bad line".to_string()),
                },
                AttestationWarningInfo {
                    kind: "over_limit".to_string(),
                    piece_id: None,
                    message: "too many lines".to_string(),
                    line: None,
                },
            ],
            compact_report_missing: false,
            selected_documents: vec![],
            requested_pieces: vec![],
            kept_pieces: vec![
                KeptPieceInfo {
                    id: "vol-01-code#1-1-clarity".to_string(),
                    document_id: "vol-01-code".to_string(),
                    chars: 42,
                    attestation: PracticeAttestationInfo::default(),
                },
                KeptPieceInfo {
                    id: "vol-01-code#2-3-tests".to_string(),
                    document_id: "vol-01-code".to_string(),
                    chars: 11,
                    attestation: PracticeAttestationInfo::default(),
                },
            ],
            omitted_pieces: vec![OmittedPieceInfo {
                id: "vol-01-code#10-dup".to_string(),
                document_id: Some("vol-01-code".to_string()),
                chars: Some(80),
                reason: "duplicate_subsumed".to_string(),
            }],
            total_chars: 53,
            selection_ran: false,
            selection_skipped_reason: None,
            failure_stage: None,
            qa_adherence: None,
            step_duration_ms: None,
            queue_wait_ms: None,
            turn_latency: None,
            timestamp: "2026-12-29T00:00:00+00:00".to_string(),
        };
        let html =
            Owner::new().with(|| best_practices_audit_view(vec![audit]).into_any().to_html());
        for expected in [
            "Bundle: manifest bundles.json (fingerprint sha256:manifest-fp)",
            "Base memory: reused (.unicron/memory/base.md)",
            "Role memory: rebuilt (.unicron/memory/implementer.md)",
            "memory rebuilt",
            "applied",
            "added focused tests",
            "waived",
            "covered by integration harness",
            "unknown piece id",
            "duplicate piece id",
            "malformed line",
            "malformed attestation",
            "over the eight-line cap",
            "bad line",
            "duplicate/subsumed",
            "Kept characters: 53",
        ] {
            assert!(html.contains(expected), "missing {expected:?} in {html}");
        }
        assert!(!html.contains("Budget:"), "{html}");
        assert!(!html.contains("over budget"), "{html}");
        assert!(!html.contains("over_budget"), "{html}");
        assert!(!html.contains("Selection model:"), "{html}");
        assert!(!html.contains("Selected documents:"), "{html}");
        assert!(!html.contains("Project memory:"), "{html}");
        assert!(!html.contains("missing attestation"), "{html}");
        assert!(!html.contains("missing attestations"), "{html}");
        assert!(!html.contains("audit-attestation-missing"), "{html}");
        assert!(
            !html.contains("missing compact compliance report"),
            "{html}"
        );
    }

    #[test]
    fn compact_audit_missing_report_is_flagged_once_without_per_piece_missing_flags() {
        let audit = BestPracticesAuditInfo {
            role: "implementer".to_string(),
            outcome: "completed".to_string(),
            needed: Some(true),
            task_model: Some("litellm/deepseek-ai/DeepSeek-V4-Flash#high".to_string()),
            bundle_fingerprint: Some("sha256:manifest-fp".to_string()),
            bundle_manifest: Some("bundles.json".to_string()),
            base_memory_path: Some(".unicron/memory/base.md".to_string()),
            base_memory_reused: true,
            role_memory_path: Some(".unicron/memory/implementer.md".to_string()),
            role_memory_reused: true,
            compact_report_missing: true,
            kept_pieces: vec![
                KeptPieceInfo {
                    id: "vol-01-code#1-1-clarity".to_string(),
                    document_id: "vol-01-code".to_string(),
                    chars: 42,
                    attestation: PracticeAttestationInfo {
                        status: "missing".to_string(),
                        evidence: None,
                    },
                },
                KeptPieceInfo {
                    id: "vol-01-code#2-3-tests".to_string(),
                    document_id: "vol-01-code".to_string(),
                    chars: 11,
                    attestation: PracticeAttestationInfo {
                        status: "missing".to_string(),
                        evidence: None,
                    },
                },
            ],
            total_chars: 53,
            timestamp: "2026-12-29T00:00:00+00:00".to_string(),
            ..Default::default()
        };
        let html =
            Owner::new().with(|| best_practices_audit_view(vec![audit]).into_any().to_html());
        assert_eq!(
            html.matches("missing compact compliance report").count(),
            1,
            "{html}"
        );
        assert!(!html.contains("missing attestation"), "{html}");
        assert!(!html.contains("missing attestations"), "{html}");
        assert!(!html.contains("audit-attestation-missing"), "{html}");
        assert!(!html.contains("audit-missing-flag\""), "{html}");
    }

    #[test]
    fn legacy_audit_record_with_missing_piece_and_over_budget_renders_safely() {
        let audit = BestPracticesAuditInfo {
            role: "implementer".to_string(),
            outcome: "completed".to_string(),
            selection_model: Some("provider/selector".to_string()),
            selection_ran: true,
            memory_version: Some("sha256:abc".to_string()),
            memory_path: Some(".unicron/memory/implementer.md".to_string()),
            memory_rebuilt: true,
            selected_documents: vec!["vol-01-code".to_string()],
            kept_pieces: vec![KeptPieceInfo {
                id: "vol-01-code#1-1-clarity".to_string(),
                document_id: "vol-01-code".to_string(),
                chars: 42,
                attestation: PracticeAttestationInfo {
                    status: "missing".to_string(),
                    evidence: None,
                },
            }],
            omitted_pieces: vec![OmittedPieceInfo {
                id: "vol-01-code#9-big".to_string(),
                document_id: Some("vol-01-code".to_string()),
                chars: Some(500),
                reason: "over_budget".to_string(),
            }],
            total_chars: 42,
            timestamp: "2026-12-22T00:00:00+00:00".to_string(),
            ..Default::default()
        };
        let html =
            Owner::new().with(|| best_practices_audit_view(vec![audit]).into_any().to_html());
        for expected in [
            "Selection model:",
            "provider/selector",
            "Project memory: rebuilt (version sha256:abc, .unicron/memory/implementer.md)",
            "Selected documents:",
            "unknown",
            "Kept characters: 42",
        ] {
            assert!(html.contains(expected), "missing {expected:?} in {html}");
        }
        assert!(!html.contains("missing attestation"), "{html}");
        assert!(!html.contains("missing attestations"), "{html}");
        assert!(!html.contains("audit-attestation-missing"), "{html}");
        assert!(!html.contains("audit-missing-flag"), "{html}");
        assert!(!html.contains("Budget:"), "{html}");
        assert!(!html.contains("over budget"), "{html}");
        assert!(!html.contains("over_budget"), "{html}");
    }

    #[test]
    fn changed_files_section_ssr_renders_header_empty_state_and_load_control() {
        let html = Owner::new().with(|| changed_files_section("t1".to_string()).to_html());
        assert!(html.contains("changed-files-section"), "{html}");
        assert!(html.contains("Changed files"), "{html}");
        assert!(html.contains("data-testid=\"changed-files\""), "{html}");
        assert!(
            html.contains("data-testid=\"changed-files-load\""),
            "{html}"
        );
        assert!(html.contains("Load changed files"), "{html}");
        assert!(
            html.contains("data-testid=\"changed-files-empty\""),
            "{html}"
        );
        let button = opening_tag(&html, "data-testid=\"changed-files-load\"");
        assert!(button.starts_with("<button"), "{button}");
        assert!(button.contains("type=\"button\""), "{button}");
        assert!(!button.contains("disabled"), "{button}");
    }

    fn sample_change_dto() -> TicketChangesDto {
        TicketChangesDto {
            baseline_sha: Some("a".repeat(40)),
            head_sha: None,
            files: vec![
                ChangedFileDto {
                    path: "src/<evil>.rs".to_string(),
                    old_path: None,
                    status: "modified".to_string(),
                    additions: 3,
                    deletions: 1,
                    binary: false,
                    truncated: false,
                },
                ChangedFileDto {
                    path: "image.bin".to_string(),
                    old_path: Some("old.bin".to_string()),
                    status: "renamed".to_string(),
                    additions: 0,
                    deletions: 0,
                    binary: true,
                    truncated: true,
                },
            ],
            truncated: true,
            error: None,
        }
    }

    fn sample_diff_dto() -> FileDiffDto {
        FileDiffDto {
            path: "src/<evil>.rs".to_string(),
            old_path: None,
            status: "modified".to_string(),
            binary: false,
            truncated: false,
            hunks: vec![DiffHunkDto {
                header: "@@ -1,2 +1,2 @@".to_string(),
                old_start: 1,
                old_lines: 2,
                new_start: 1,
                new_lines: 2,
                lines: vec![
                    DiffLineDto {
                        kind: "context".to_string(),
                        old_line: Some(1),
                        new_line: Some(1),
                        text: "same".to_string(),
                    },
                    DiffLineDto {
                        kind: "deleted".to_string(),
                        old_line: Some(2),
                        new_line: None,
                        text: "<script>alert(\"x\")</script>".to_string(),
                    },
                    DiffLineDto {
                        kind: "added".to_string(),
                        old_line: None,
                        new_line: Some(2),
                        text: "safe & <b>".to_string(),
                    },
                ],
            }],
        }
    }

    #[test]
    fn changed_files_panel_renders_rows_and_side_by_side_diff_with_escaping() {
        let html = Owner::new().with(|| {
            let state = ChangedFilesState::new();
            state.changes.set(Some(sample_change_dto()));
            state.selected_path.set(Some("src/<evil>.rs".to_string()));
            state.diff.set(Some(sample_diff_dto()));
            changed_files_panel("t1".to_string(), state).to_html()
        });
        assert!(html.contains("data-testid=\"changed-files\""), "{html}");
        assert_eq!(
            html.matches("data-testid=\"changed-file\"").count(),
            2,
            "{html}"
        );
        assert!(html.contains("src/&lt;evil&gt;.rs"), "{html}");
        assert!(!html.contains("<evil>"), "path must be escaped: {html}");
        assert!(html.contains("src/&lt;evil&gt;.rs") || html.contains("&lt;evil&gt;"));
        assert!(html.contains("+3/-1"), "{html}");
        assert!(html.contains("file-status-modified"), "{html}");
        assert!(html.contains("file-status-renamed"), "{html}");
        assert!(html.contains("from old.bin"), "{html}");
        assert!(html.contains("binary"), "{html}");
        assert!(html.contains("truncated"), "{html}");
        assert!(
            html.contains("data-testid=\"changed-files-truncated\""),
            "{html}"
        );
        assert!(
            html.contains("Comparing aaaaaaaaaaaa to the working tree"),
            "{html}"
        );
        assert!(html.contains("data-testid=\"diff-view\""), "{html}");
        assert!(html.contains("class=\"diff-table\""), "{html}");
        assert!(html.contains("diff-line-added"), "{html}");
        assert!(html.contains("diff-line-deleted"), "{html}");
        assert!(html.contains("diff-line-context"), "{html}");
        assert!(html.contains("diff-old"), "{html}");
        assert!(html.contains("diff-new"), "{html}");
        assert!(html.contains("@@ -1,2 +1,2 @@"), "{html}");
        assert_eq!(
            html.matches("data-testid=\"diff-line-old\"").count(),
            3,
            "{html}"
        );
        assert_eq!(
            html.matches("data-testid=\"diff-line-new\"").count(),
            3,
            "{html}"
        );
        assert!(
            !html.contains("<script>alert"),
            "diff text must be escaped: {html}"
        );
        assert!(html.contains("&lt;script&gt;alert("), "{html}");
        assert!(html.contains("safe &amp; &lt;b&gt;"), "{html}");
        assert!(html.contains(">Old</th>"), "{html}");
        assert!(html.contains(">New</th>"), "{html}");
    }

    #[test]
    fn diff_view_renders_binary_and_truncated_notices_without_hunks() {
        let binary = FileDiffDto {
            path: "image.bin".to_string(),
            old_path: None,
            status: "modified".to_string(),
            binary: true,
            truncated: true,
            hunks: Vec::new(),
        };
        let html = Owner::new().with(|| diff_view(&binary).to_html());
        assert!(html.contains("data-testid=\"diff-view\""), "{html}");
        assert!(html.contains("data-testid=\"diff-binary\""), "{html}");
        assert!(html.contains("data-testid=\"diff-truncated\""), "{html}");
        assert!(!html.contains("class=\"diff-table\""), "{html}");

        let no_hunks = FileDiffDto {
            path: "renamed.txt".to_string(),
            old_path: Some("old.txt".to_string()),
            status: "renamed".to_string(),
            ..Default::default()
        };
        let html = Owner::new().with(|| diff_view(&no_hunks).to_html());
        assert!(html.contains("data-testid=\"diff-empty\""), "{html}");
        assert!(html.contains("old.txt"), "{html}");
    }

    #[test]
    fn detail_view_renders_current_state_and_changed_files_only_with_linked_change() {
        let render = |change_id: Option<String>| {
            Owner::new().with(move || {
                let data = TicketDetail {
                    id: "t1".to_string(),
                    title: "Detail fixture".to_string(),
                    status: "implementing".to_string(),
                    change_id,
                    current_state_doc: Some("current state document".to_string()),
                    ..Default::default()
                };
                let board = RwSignal::new(BoardData::default());
                let detail = RwSignal::new(None::<TicketDetail>);
                let message = RwSignal::new(None::<String>);
                detail_view(
                    data,
                    board,
                    Arc::new(BoardRefreshState::default()),
                    detail,
                    Arc::new(DetailRefreshState::default()),
                    message,
                    RwSignal::new(None::<String>),
                    RwSignal::new(None::<String>),
                    RwSignal::new(None::<crate::dto::TranscriptData>),
                    Arc::new(TranscriptRefreshState::default()),
                )
                .to_html()
            })
        };

        let linked = render(Some("add-feature".to_string()));
        assert!(linked.contains("Current state"), "{linked}");
        assert!(linked.contains("current state document"), "{linked}");
        assert!(linked.contains("Changed files"), "{linked}");
        assert!(linked.contains("data-testid=\"changed-files\""), "{linked}");
        assert!(
            linked.contains("data-testid=\"changed-files-load\""),
            "{linked}"
        );

        let unlinked = render(None);
        assert!(unlinked.contains("Current state"), "{unlinked}");
        assert!(
            !unlinked.contains("data-testid=\"changed-files\""),
            "{unlinked}"
        );
    }

    #[test]
    fn board_events_refresh_open_detail_for_audit_browser_and_preflight_updates() {
        for event in [
            BoardEvent::TicketUpdated {
                ticket_id: "t1".to_string(),
                status: "implementing".to_string(),
            },
            BoardEvent::TicketCreated {
                ticket_id: "t1".to_string(),
                status: "idea".to_string(),
            },
            BoardEvent::SessionActivity {
                ticket_id: "t1".to_string(),
                session_id: "s1".to_string(),
                generating: true,
            },
            BoardEvent::Refresh,
        ] {
            assert!(
                board_event_refreshes_detail(&event),
                "event must refresh open detail: {event:?}"
            );
        }
        assert!(!board_event_refreshes_detail(
            &BoardEvent::TranscriptUpdated {
                ticket_id: "t1".to_string(),
                session_id: "s1".to_string(),
            }
        ));
    }
}
