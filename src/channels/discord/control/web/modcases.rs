//! Admin-only moderation case history and actions for the control panel.

use axum::Router;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Extension, Json};
use chrono::{Datelike, TimeZone, Utc};
use serde::Deserialize;
use serde_json::{Value, json};

use super::super::super::modcmd::{self, ModError};
use super::super::super::modcmd_store::{self as store, Case, Filter, Kind};
use super::{ApiError, ApiResult, Caller, Panel, ok};

pub fn admin_routes() -> Router<Panel> {
    Router::new()
        .route("/modcases", get(list))
        .route("/modcases/{id}/reason", post(reason))
        .route("/modcases/{id}/unwarn", post(unwarn))
        .route("/modcases/{id}/lift", post(lift))
        .route("/modcases/{id}/duration", post(change_duration))
        .route("/modcases/lockdown", post(lockdown))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaseQuery {
    member: Option<String>,
    moderator: Option<String>,
    kind: Option<String>,
    active_timed: Option<bool>,
    page: Option<u32>,
    limit: Option<u32>,
}

fn filter_id(raw: Option<&str>, label: &str) -> Result<Option<u64>, ApiError> {
    raw.map(|s| {
        s.parse::<u64>()
            .ok()
            .filter(|&id| id > 0 && s.bytes().all(|byte| byte.is_ascii_digit()))
            .ok_or_else(|| ApiError::bad(format!("Enter a valid {label} ID.")))
    })
    .transpose()
}

fn case_number(raw: &str) -> Result<i64, ApiError> {
    raw.parse::<i64>()
        .ok()
        .filter(|&id| id > 0 && raw.bytes().all(|byte| byte.is_ascii_digit()))
        .ok_or_else(|| ApiError::bad("Enter a positive case number."))
}

fn unavailable(message: &str) -> ApiError {
    ApiError(StatusCode::SERVICE_UNAVAILABLE, message.into())
}

fn guild(panel: &Panel) -> Result<u64, ApiError> {
    panel
        .data
        .guild()
        .and_then(|guild| guild.id.parse::<u64>().ok())
        .filter(|&id| id != 0)
        .ok_or_else(|| unavailable("Discord isn't connected right now."))
}

fn case_json(case: &Case, now: i64) -> Value {
    let time_elapsed = case.expires_at.is_some_and(|expiry| expiry <= now);
    let (status, can_lift) = match case.kind {
        Kind::Warn if case.deleted => ("Removed", false),
        Kind::Warn => ("Active", false),
        Kind::Ban if case.active && time_elapsed => ("Unban due", true),
        Kind::Ban if case.active => ("Active", true),
        Kind::Timeout if case.active && time_elapsed => ("Expired", false),
        Kind::Timeout if case.active => ("Active", true),
        Kind::Ban | Kind::Timeout => ("Closed", false),
        _ => ("Recorded", false),
    };
    json!({
        "id": case.id,
        "kind": case.kind.key(),
        "kind_label": case.kind.label(),
        "member": { "id": case.target_id.to_string(), "name": case.target_name },
        "moderator": { "id": case.moderator_id.to_string(), "name": case.moderator_name },
        "reason": case.reason,
        "created_at": case.created_at,
        "duration_secs": case.duration_secs,
        "duration_label": case.duration_secs.map(modcmd::duration_words),
        "expires_at": case.expires_at,
        "dm_delivered": case.dm_delivered,
        "has_log_post": case.log_channel_id.is_some() && case.log_message_id.is_some(),
        "related_case_id": case.related_case_id,
        "status": status,
        "can_unwarn": case.kind == Kind::Warn && !case.deleted,
        "can_lift": can_lift,
        "can_change_duration": can_lift && case.duration_secs.is_some(),
    })
}

async fn list(State(panel): State<Panel>, Query(query): Query<CaseQuery>) -> ApiResult {
    let member = filter_id(query.member.as_deref(), "member")?;
    let moderator = filter_id(query.moderator.as_deref(), "moderator")?;
    let kind = query
        .kind
        .as_deref()
        .map(|key| Kind::from_key(key).ok_or_else(|| ApiError::bad("Choose a case kind.")))
        .transpose()?;
    let page = query.page.unwrap_or(1);
    let limit = query.limit.unwrap_or(25);
    if !(1..=100).contains(&limit) {
        return Err(ApiError::bad("Use a page size from 1 to 100."));
    }
    let offset = page
        .checked_sub(1)
        .and_then(|n| n.checked_mul(limit))
        .ok_or_else(|| ApiError::bad("Choose a valid page number."))?;
    let guild_id = guild(&panel)?;
    let now = Utc::now();
    let filter = Filter {
        guild_id,
        target_id: member,
        moderator_id: moderator,
        kind,
        active_timed_at: query
            .active_timed
            .unwrap_or_default()
            .then_some(now.timestamp()),
        ..Filter::default()
    };
    let db =
        store::db().ok_or_else(|| unavailable("The moderation case store isn't available."))?;
    let india = now.with_timezone(&super::super::super::stats::ist());
    let month_start = india
        .timezone()
        .with_ymd_and_hms(india.year(), india.month(), 1, 0, 0, 0)
        .single()
        .ok_or_else(|| ApiError::internal("couldn't find the start of the month"))?
        .timestamp();
    let now = now.timestamp();
    let (cases, total, summary) = tokio::task::spawn_blocking(move || {
        let db = db.lock();
        let (cases, total) = db.list(&filter, limit, offset)?;
        let summary = db.summary(guild_id, now, month_start, now - 30 * 86_400)?;
        Ok::<_, rusqlite::Error>((cases, total, summary))
    })
    .await
    .map_err(ApiError::internal)?
    .map_err(ApiError::internal)?;
    ok(json!({
        "results": cases.iter().map(|case| case_json(case, now)).collect::<Vec<_>>(),
        "page": page,
        "limit": limit,
        "total": total,
        "kinds": Kind::ALL.iter().map(|kind| json!({ "id": kind.key(), "label": kind.label() })).collect::<Vec<_>>(),
        "summary": {
            "active_temp_bans": summary.active_temp_bans,
            "active_timeouts": summary.active_timeouts,
            "warnings_this_month": summary.warnings_this_month,
            "moderators": summary.moderators.iter().map(|m| json!({
                "id": m.moderator_id.to_string(), "name": m.moderator_name, "count": m.count,
            })).collect::<Vec<_>>(),
        },
    }))
}

fn action_error(error: ModError) -> ApiError {
    match error {
        ModError::Invalid(message) => ApiError::bad(message),
        ModError::NotFound => ApiError::not_found("That case doesn't exist."),
        ModError::Conflict(message) => ApiError(StatusCode::CONFLICT, message),
        ModError::Unavailable(message) => unavailable(&message),
        ModError::Discord(message) => ApiError(StatusCode::BAD_GATEWAY, message),
        ModError::Store => ApiError::internal(error),
    }
}

async fn admin_name(panel: &Panel, user: u64) -> String {
    panel
        .data
        .member(user)
        .await
        .map(|member| member.name)
        .unwrap_or_else(|| user.to_string())
}

fn finish(case: Case, original: i64, user: u64, action: &str, message: &str) -> ApiResult {
    let key = format!("modcases:{action}:{original}");
    let detail = format!("Case #{original} · recorded as #{}", case.id);
    audit_action(&key, &detail, user);
    ok(json!({ "case_number": case.id, "message": format!("{message} Case #{}.", case.id) }))
}

fn audit_action(key: &str, detail: &str, user: u64) {
    if let Err(error) = super::super::log_change(key, None, Some(detail), user) {
        tracing::warn!(%error, %key, "mod cases: couldn't record panel action in the activity log");
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reason {
    reason: String,
}

async fn reason(
    State(panel): State<Panel>,
    Extension(Caller(user)): Extension<Caller>,
    Path(raw): Path<String>,
    Json(body): Json<Reason>,
) -> ApiResult {
    let id = case_number(&raw)?;
    let guild = guild(&panel)?;
    let name = admin_name(&panel, user).await;
    let case = modcmd::panel_edit_reason(super::context(), guild, id, user, &name, &body.reason)
        .await
        .map_err(action_error)?;
    finish(case, id, user, "reason", "Reason updated.")
}

async fn unwarn(
    State(panel): State<Panel>,
    Extension(Caller(user)): Extension<Caller>,
    Path(raw): Path<String>,
) -> ApiResult {
    let id = case_number(&raw)?;
    let guild = guild(&panel)?;
    let name = admin_name(&panel, user).await;
    let case = modcmd::panel_unwarn(super::context(), guild, id, user, &name)
        .await
        .map_err(action_error)?;
    finish(case, id, user, "unwarn", "Warning removed.")
}

async fn lift(
    State(panel): State<Panel>,
    Extension(Caller(user)): Extension<Caller>,
    Path(raw): Path<String>,
) -> ApiResult {
    let id = case_number(&raw)?;
    let guild = guild(&panel)?;
    let ctx = super::context().ok_or_else(|| unavailable("Discord isn't connected right now."))?;
    let name = admin_name(&panel, user).await;
    let case = modcmd::panel_lift(ctx, guild, id, user, &name)
        .await
        .map_err(action_error)?;
    match case.kind {
        Kind::Unban => finish(case, id, user, "unban", "Member unbanned."),
        Kind::Untimeout => finish(case, id, user, "untimeout", "Timeout lifted."),
        _ => Err(ApiError::internal("lift returned an unexpected case kind")),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CaseDuration {
    duration: String,
}

async fn change_duration(
    State(panel): State<Panel>,
    Extension(Caller(user)): Extension<Caller>,
    Path(raw): Path<String>,
    Json(body): Json<CaseDuration>,
) -> ApiResult {
    let id = case_number(&raw)?;
    let guild = guild(&panel)?;
    let ctx = super::context().ok_or_else(|| unavailable("Discord isn't connected right now."))?;
    let case = modcmd::panel_change_duration(ctx, guild, id, user, &body.duration)
        .await
        .map_err(action_error)?;
    let length = modcmd::duration_words(case.duration_secs.unwrap_or_default());
    let message = format!("Updated case #{} to {length}.", case.id);
    audit_action(&format!("modcases:duration:{id}"), &message, user);
    ok(json!({ "case_number": case.id, "message": message }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Lockdown {
    lock: bool,
}

async fn lockdown(
    State(panel): State<Panel>,
    Extension(Caller(user)): Extension<Caller>,
    Json(body): Json<Lockdown>,
) -> ApiResult {
    let guild = guild(&panel)?;
    let ctx = super::context().ok_or_else(|| unavailable("Discord isn't connected right now."))?;
    let message = modcmd::panel_lockdown(ctx, guild, user, body.lock)
        .await
        .map_err(action_error)?;
    let key = if body.lock {
        "modcases:lockdown_on"
    } else {
        "modcases:lockdown_off"
    };
    audit_action(key, &message, user);
    ok(json!({ "message": message }))
}

pub fn audit_entry(entry: &super::super::AuditEntry) -> serde_json::Map<String, Value> {
    let action = entry.key.split(':').nth(1);
    let label = match action {
        Some("reason") => "Edited a moderation case reason",
        Some("unwarn") => "Removed a warning",
        Some("unban") => "Unbanned a member",
        Some("untimeout") => "Lifted a timeout",
        Some("duration") => "Changed the length of a timed case",
        Some("lockdown_on") => "Locked the lockdown channels",
        Some("lockdown_off") => "Unlocked the lockdown channels",
        _ => "Updated a moderation case",
    };
    serde_json::Map::from_iter([
        ("label".into(), json!(label)),
        (
            "section".into(),
            json!({ "id": "modcmd", "title": "Mod cases", "icon": "🛡️" }),
        ),
        ("change".into(), json!(entry.new)),
        ("old".into(), Value::Null),
        ("new".into(), Value::Null),
    ])
}
