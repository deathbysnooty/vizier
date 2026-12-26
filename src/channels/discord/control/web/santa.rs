//! The Secret Santa panel API and the private-by-link drawing page.
//!
//! A pair's token is the only credential used on the canvas routes. Those
//! routes never serve the assignment list, the giver's identity, or a file
//! path. The panel routes use the ordinary admin session.

use std::collections::HashSet;
use std::io::Cursor;
use std::net::SocketAddr;
use std::time::Instant;

use axum::Router;
use axum::body::Body;
use axum::extract::{ConnectInfo, DefaultBodyLimit, FromRequest, Path, Request, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json};
use axum_extra::extract::Multipart;
use chrono::Utc;
use image::codecs::png::{PngDecoder, PngEncoder};
use image::error::LimitErrorKind;
use image::{DynamicImage, ExtendedColorType, ImageEncoder, ImageError, Limits, Rgb, RgbImage};
use reqwest::Url;
use serde::Deserialize;
use serde_json::{Value, json};

use super::super::super::santa::{self, Settings};
use super::super::super::santa_store::{self as store, GiftDraft, SaveGift};
use super::super::ui;
use super::msglog::member_json;
use super::{ApiError, ApiResult, Caller, Panel, ok};

const PAGE_HTML: &str = include_str!("../ui/santa.html");
const PAGE_JS: &str = include_str!("../ui/santa.js");
const MAX_PNG: usize = 3 * 1024 * 1024;
pub(super) const MAX_UPLOAD: usize = MAX_PNG + 16 * 1024;
const MAX_SIDE: u32 = 1_000;
const PNG_MAGIC: &[u8; 8] = b"\x89PNG\r\n\x1a\n";
const REVEALED: &str = "The reveal has started. Drawings are closed.";
const PAUSED: &str = "Secret Santa drawings are paused right now.";
const CHANGED: &str = "Your giftee has changed. Reload this page to see your new assignment.";
const INVALID_GIF: &str = "Only Tenor or Giphy links work here.";
const MAX_GIF_CHARS: usize = 300;

/// Mounted on the outer panel router, without panel cookies or sign-in.
pub fn routes() -> Router<Panel> {
    Router::new()
        .route("/santa/practice", get(practice_page))
        .route("/santa/practice/state", get(practice_state))
        .route("/santa/{token}", get(page))
        .route("/santa/{token}/state", get(state))
        .route(
            "/santa/{token}/gift",
            get(public_gift)
                .post(save)
                .layer(DefaultBodyLimit::max(MAX_UPLOAD)),
        )
        .route_layer(middleware::from_fn(rate_limit))
        .route("/assets/santa.js", get(canvas_script))
}

/// Mounted below /api and wrapped in the usual admin check by the caller.
pub fn admin_routes() -> Router<Panel> {
    Router::new()
        .route("/santa", get(overview))
        .route("/santa/post", post(post_signup))
        .route("/santa/draw", post(draw))
        .route("/santa/nudge", post(nudge))
        .route("/santa/reveal", post(reveal))
        .route("/santa/reassign", post(reassign))
        .route("/santa/splice", post(splice))
        .route("/santa/gift/{id}", get(admin_gift))
}

async fn rate_limit(req: Request, next: Next) -> Response {
    canvas_rate_limit(req, next, "santa").await
}

pub(super) async fn canvas_rate_limit(req: Request, next: Next, budget: &str) -> Response {
    let peer = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|c| c.0);
    let ip = super::client_ip(req.headers(), peer);
    // Keep each canvas and Sudoku on separate budgets in the same limiter.
    if !super::sudoku::allow(&format!("{budget}:{ip}"), Instant::now()) {
        return private(
            (
                StatusCode::TOO_MANY_REQUESTS,
                "Slow down a moment, then try again.",
            )
                .into_response(),
        );
    }
    next.run(req).await
}

pub(super) fn private(mut res: Response) -> Response {
    let h = res.headers_mut();
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, private"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    h.insert(
        "x-robots-tag",
        HeaderValue::from_static("noindex, nofollow"),
    );
    res
}

pub(super) fn unknown() -> Response {
    private((StatusCode::NOT_FOUND, "Not found").into_response())
}

fn response(status: StatusCode, message: &str) -> Response {
    private((status, Json(json!({ "error": message }))).into_response())
}

fn public_error(err: crate::error::VizierError) -> Response {
    tracing::warn!("Secret Santa canvas: {}", err);
    response(
        StatusCode::SERVICE_UNAVAILABLE,
        "The drawing page couldn't be loaded. Try again in a moment.",
    )
}

fn store_db() -> Result<&'static parking_lot::Mutex<store::Store>, ApiError> {
    store::db().ok_or_else(|| {
        ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "The Secret Santa store isn't open.".into(),
        )
    })
}

pub(super) fn valid_token(token: &str) -> bool {
    // Thirty-two random bytes in unpadded URL-safe base64.
    token.len() == 43
        && token
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-')
}

/// The practice page: the real drawing page with a made-up person, for trying
/// the tools on a phone before the draw. Nothing is stored; the page itself
/// refuses to send a save.
async fn practice_page() -> Response {
    canvas_page("santa.html", PAGE_HTML)
}

async fn practice_state() -> Response {
    let due = santa::settings().map(|s| santa::date(s.gifts_due)).unwrap_or_default();
    private(
        Json(json!({
            "name": "a practice person",
            "likes": "cats, chai, rainy days",
            "due": due,
            "editable": true,
            "closed": null,
            "spliced": false,
            "practice": true,
            "gift": null,
        }))
        .into_response(),
    )
}

async fn page(Path(token): Path<String>) -> Response {
    let Some(db) = store::db().filter(|_| valid_token(&token)) else {
        return unknown();
    };
    match db.lock().pair_for_token(&token) {
        Ok(Some(_)) => canvas_page("santa.html", PAGE_HTML),
        Ok(None) => unknown(),
        Err(err) => public_error(err),
    }
}

pub(super) async fn canvas_script() -> Response {
    super::asset(
        "text/javascript; charset=utf-8",
        ui::file("santa.js", PAGE_JS),
    )
}

pub(super) fn canvas_page(name: &str, embedded: &'static str) -> Response {
    let mut res = Response::new(super::text_body(ui::file(name, embedded)));
    res.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    res.headers_mut().insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(
            "default-src 'self'; img-src 'self' blob: data:; style-src 'self' 'unsafe-inline'; \
             frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ),
    );
    private(res)
}

struct CanvasState {
    giftee: u64,
    name: String,
    likes: String,
    due: i64,
    closed: Option<&'static str>,
    gift: Option<store::Gift>,
    spliced: bool,
}

fn closed(db: &store::Store, settings: &Settings, now: i64) -> crate::Result<Option<&'static str>> {
    if now >= settings.reveal || db.claimed(store::REVEAL_STARTED)? {
        return Ok(Some(REVEALED));
    }
    Ok((!settings.enabled).then_some(PAUSED))
}

fn canvas_state(db: &store::Store, token: &str) -> crate::Result<Option<CanvasState>> {
    let Some(pair) = db.pair_for_token(token)? else {
        return Ok(None);
    };
    let settings = santa::settings()?;
    Ok(Some(CanvasState {
        giftee: pair.giftee,
        name: pair.giftee_name,
        likes: pair.likes,
        due: settings.gifts_due,
        closed: closed(db, &settings, Utc::now().timestamp())?,
        gift: db.gift(pair.id)?,
        spliced: pair.batch == "spliced",
    }))
}

async fn state(State(panel): State<Panel>, Path(token): Path<String>) -> Response {
    let Some(db) = store::db().filter(|_| valid_token(&token)) else {
        return unknown();
    };
    let canvas = canvas_state(&db.lock(), &token);
    match canvas {
        Ok(Some(canvas)) => private(
            Json(json!({
                "name": panel.cached_name(canvas.giftee).unwrap_or(canvas.name),
                "likes": canvas.likes,
                "due": santa::date(canvas.due),
                "editable": canvas.closed.is_none(),
                "closed": canvas.closed,
                "spliced": canvas.spliced,
                "gift": canvas.gift.map(|gift| json!({
                    "note": gift.note,
                    "show_ok": gift.show_ok,
                    "gif": gift.gif,
                    "updated_at": gift.updated_at,
                })),
            }))
            .into_response(),
        ),
        Ok(None) => unknown(),
        Err(err) => public_error(err),
    }
}

fn image_response(bytes: Vec<u8>) -> Response {
    let mut res = private(Response::new(Body::from(bytes)));
    res.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    res
}

async fn public_gift(Path(token): Path<String>) -> Response {
    let Some(db) = store::db().filter(|_| valid_token(&token)) else {
        return unknown();
    };
    match tokio::task::spawn_blocking(move || -> crate::Result<Option<Vec<u8>>> {
        let db = db.lock();
        let Some(pair) = db.pair_for_token(&token)? else {
            return Ok(None);
        };
        db.gift(pair.id)?
            .map(|gift| db.read_gift(&gift))
            .transpose()
    })
    .await
    {
        Ok(Ok(Some(bytes))) => image_response(bytes),
        Ok(Ok(None)) => unknown(),
        Ok(Err(err)) => public_error(err),
        Err(err) => public_error(crate::error::VizierError(err.to_string())),
    }
}

struct Upload {
    png: Vec<u8>,
    note: String,
    show_ok: bool,
    gif: Option<String>,
    spliced: bool,
}

pub(super) fn upload_error(err: axum_extra::extract::multipart::MultipartError) -> Box<Response> {
    if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
        Box::new(response(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Pictures can be at most 3 MB.",
        ))
    } else {
        bad_upload()
    }
}

pub(super) fn bad_upload() -> Box<Response> {
    Box::new(response(
        StatusCode::BAD_REQUEST,
        "That upload couldn't be read. Try saving again.",
    ))
}

fn clean_gif(input: &str) -> Result<Option<String>, &'static str> {
    let input = input.trim();
    if input.is_empty() {
        return Ok(None);
    }
    if input.chars().count() > MAX_GIF_CHARS || input.bytes().any(|c| c.is_ascii_control()) {
        return Err(INVALID_GIF);
    }

    // Inspect the original authority because the URL parser removes empty
    // userinfo and the default HTTPS port when serializing the URL.
    let (_, tail) = input
        .split_once("://")
        .filter(|(scheme, _)| scheme.eq_ignore_ascii_case("https"))
        .ok_or(INVALID_GIF)?;
    let authority = tail.split(['/', '\\', '?', '#']).next().unwrap_or_default();
    if authority.is_empty() || authority.contains(['@', ':']) {
        return Err(INVALID_GIF);
    }

    let url = Url::parse(input).map_err(|_| INVALID_GIF)?;
    let host = url.host_str().ok_or(INVALID_GIF)?;
    let allowed_host = host.split('.').all(|label| !label.is_empty())
        && ["tenor.com", "giphy.com"].into_iter().any(|domain| {
            host == domain
                || host
                    .strip_suffix(domain)
                    .is_some_and(|prefix| prefix.ends_with('.'))
        });
    // Keep the normalized URL within the limit when the drawing is edited again.
    if !allowed_host || url.as_str().chars().count() > MAX_GIF_CHARS {
        return Err(INVALID_GIF);
    }
    Ok(Some(url.into()))
}

async fn upload(req: Request) -> Result<Upload, Box<Response>> {
    let mut form = Multipart::from_request(req, &())
        .await
        .map_err(|_| bad_upload())?;
    let (mut png, mut note, mut show_ok, mut gif, mut spliced) = (None, None, None, None, None);
    while let Some(field) = form.next_field().await.map_err(upload_error)? {
        match field.name() {
            Some("png") if png.is_none() => {
                png = Some(field.bytes().await.map_err(upload_error)?.to_vec());
            }
            Some("note") if note.is_none() => {
                let text = field.text().await.map_err(upload_error)?;
                if text.chars().count() > 300 {
                    return Err(Box::new(response(
                        StatusCode::BAD_REQUEST,
                        "Your note can be up to 300 characters.",
                    )));
                }
                note = Some(text);
            }
            Some("gif") if gif.is_none() => {
                let text = field.text().await.map_err(upload_error)?;
                gif = Some(clean_gif(&text).map_err(|message| {
                    Box::new(private((StatusCode::BAD_REQUEST, message).into_response()))
                })?);
            }
            Some("show_ok") if show_ok.is_none() => {
                show_ok = match field.text().await.map_err(upload_error)?.as_str() {
                    "true" => Some(true),
                    "false" => Some(false),
                    _ => return Err(bad_upload()),
                };
            }
            Some("spliced") if spliced.is_none() => {
                spliced = match field.text().await.map_err(upload_error)?.as_str() {
                    "true" => Some(true),
                    "false" => Some(false),
                    _ => return Err(bad_upload()),
                };
            }
            _ => return Err(bad_upload()),
        }
    }
    Ok(Upload {
        png: png.ok_or_else(bad_upload)?,
        note: note.unwrap_or_default(),
        show_ok: show_ok.unwrap_or(true),
        gif: gif.flatten(),
        spliced: spliced.unwrap_or(false),
    })
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum InvalidPng {
    TooBig,
    WrongFormat,
    Dimensions,
    Broken,
}

impl InvalidPng {
    pub(super) fn response(self) -> Response {
        let (status, words) = match self {
            Self::TooBig => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "Pictures can be at most 3 MB.",
            ),
            Self::WrongFormat => (StatusCode::BAD_REQUEST, "Please save a PNG drawing."),
            Self::Dimensions => (
                StatusCode::BAD_REQUEST,
                "Pictures can be up to 1000 × 1000 pixels.",
            ),
            Self::Broken => (
                StatusCode::BAD_REQUEST,
                "That PNG couldn't be read. Try saving again.",
            ),
        };
        response(status, words)
    }
}

/// Decode with pixel and allocation limits, then encode only the visible
/// pixels. The delivered PNG carries no metadata from the uploaded file.
pub(super) fn clean_png(bytes: &[u8]) -> Result<Vec<u8>, InvalidPng> {
    if bytes.len() > MAX_PNG {
        return Err(InvalidPng::TooBig);
    }
    if !bytes.starts_with(PNG_MAGIC) {
        return Err(InvalidPng::WrongFormat);
    }
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(16 * 1024 * 1024);
    let decoder = PngDecoder::with_limits(Cursor::new(bytes), limits).map_err(|err| match err {
        ImageError::Limits(limit) if limit.kind() == LimitErrorKind::DimensionError => {
            InvalidPng::Dimensions
        }
        _ => InvalidPng::Broken,
    })?;
    let decoded = DynamicImage::from_decoder(decoder).map_err(|_| InvalidPng::Broken)?;
    let rgb = if decoded.color().has_alpha() {
        let rgba = decoded.into_rgba8();
        RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
            let [r, g, b, a] = rgba.get_pixel(x, y).0;
            let a = u16::from(a);
            let over_white = |ink| ((u16::from(ink) * a + 255 * (255 - a) + 127) / 255) as u8;
            Rgb([over_white(r), over_white(g), over_white(b)])
        })
    } else {
        decoded.into_rgb8()
    };
    let mut output = Vec::new();
    PngEncoder::new(&mut output)
        .write_image(
            rgb.as_raw(),
            rgb.width(),
            rgb.height(),
            ExtendedColorType::Rgb8,
        )
        .map_err(|_| InvalidPng::Broken)?;
    if output.len() > MAX_PNG {
        return Err(InvalidPng::TooBig);
    }
    Ok(output)
}

fn editing_closed(words: &str) -> Response {
    response(StatusCode::CONFLICT, words)
}

async fn save(Path(token): Path<String>, req: Request) -> Response {
    let Some(db) = store::db().filter(|_| valid_token(&token)) else {
        return unknown();
    };
    {
        let db = db.lock();
        match db.pair_for_token(&token) {
            Ok(Some(_)) => (),
            Ok(None) => return unknown(),
            Err(err) => return public_error(err),
        }
        match santa::settings().and_then(|settings| closed(&db, &settings, Utc::now().timestamp()))
        {
            Ok(None) => (),
            Ok(Some(words)) => return editing_closed(words),
            Err(err) => return public_error(err),
        }
    }
    let input = match upload(req).await {
        Ok(input) => input,
        Err(res) => return *res,
    };
    match tokio::task::spawn_blocking(move || {
        let png = clean_png(&input.png).map_err(|err| Box::new(err.response()))?;
        // Check the assignment under the same lock as the save. Splicing
        // keeps the token active while changing who the drawing is for.
        let db = db.lock();
        let checked_error = |err| Box::new(public_error(err));
        let settings = santa::settings().map_err(checked_error)?;
        let updated_at = Utc::now().timestamp();
        if !settings.enabled {
            if db.pair_for_token(&token).map_err(checked_error)?.is_none() {
                return Err(Box::new(unknown()));
            }
            let words = closed(&db, &settings, updated_at)
                .map_err(checked_error)?
                .unwrap_or(PAUSED);
            return Err(Box::new(editing_closed(words)));
        }
        let pair = db
            .pair_for_token(&token)
            .map_err(checked_error)?
            .ok_or_else(|| Box::new(unknown()))?;
        if (pair.batch == "spliced") != input.spliced {
            return Err(Box::new(editing_closed(CHANGED)));
        }
        db.save_gift(
            &token,
            GiftDraft {
                png: &png,
                note: &input.note,
                show_ok: input.show_ok,
                gif: input.gif.as_deref(),
            },
            updated_at,
            settings.reveal,
        )
        .map(|saved| (saved, settings.gifts_due, updated_at))
        .map_err(checked_error)
    })
    .await
    {
        Ok(Ok((SaveGift::Saved, due, updated_at))) => private(
            Json(json!({
                "message": format!("Saved ✓ — you can keep editing until {}", santa::date(due)),
                "updated_at": updated_at,
            }))
            .into_response(),
        ),
        Ok(Ok((SaveGift::Missing, _, _))) => unknown(),
        Ok(Ok((SaveGift::Closed, _, _))) => editing_closed(REVEALED),
        Ok(Err(res)) => *res,
        Err(err) => public_error(crate::error::VizierError(err.to_string())),
    }
}

#[derive(Default, serde::Serialize)]
struct Actions {
    post: bool,
    draw: bool,
    nudge: bool,
    reveal: bool,
    reassign: bool,
    splice: bool,
}

fn dates(s: &Settings, next_draw: Option<i64>) -> Value {
    json!({
        "first_draw": s.first_draw,
        "late_draw_time": s.late_draw_time.format("%H:%M").to_string(),
        "next_draw": next_draw,
        "signup_closes": s.signup_closes,
        "gifts_due": s.gifts_due,
        "reveal": s.reveal,
        "names_out": s.names_out,
    })
}

async fn overview(State(panel): State<Panel>) -> ApiResult {
    let db = store_db()?.lock();
    let entries = db.entrants().map_err(ApiError::internal)?;
    let waiting: HashSet<_> = db
        .waiting()
        .map_err(ApiError::internal)?
        .into_iter()
        .map(|entry| entry.user)
        .collect();
    let pairs = db.pairs().map_err(ApiError::internal)?;
    let post = db.post().map_err(ApiError::internal)?;
    let reveal_started = db
        .claimed(store::REVEAL_STARTED)
        .map_err(ApiError::internal)?;
    let names_started = db
        .claimed(store::NAMES_STARTED)
        .map_err(ApiError::internal)?;
    let first_draw_done = !pairs.is_empty();
    let first_draw_waiting = !first_draw_done
        && db
            .claimed(santa::FIRST_DRAW_STEP)
            .map_err(ApiError::internal)?;
    let close_draw_done = db
        .claimed(santa::CLOSE_DRAW_DONE)
        .map_err(ApiError::internal)?;
    let now = Utc::now().timestamp();
    let (enabled, phase, dates, actions, settings_error) = match santa::settings() {
        Ok(s) => {
            let phase = s.phase(now, first_draw_done, reveal_started, names_started);
            let before_reveal = s.enabled && now < s.reveal && !reveal_started && !names_started;
            let drawing = before_reveal && first_draw_done;
            let next_draw = if before_reveal && post.is_some() {
                s.next_draw(&db, now).map_err(ApiError::internal)?
            } else {
                None
            };
            let actions = Actions {
                post: before_reveal
                    && post.is_none()
                    && s.channel.is_some()
                    && now < s.signup_closes,
                draw: before_reveal && post.is_some() && waiting.len() >= 3,
                nudge: drawing,
                reveal: s.enabled
                    && post.is_some()
                    && now >= s.signup_closes
                    && (first_draw_done || !waiting.is_empty())
                    && !reveal_started
                    && !names_started,
                reassign: drawing,
                splice: drawing && !waiting.is_empty(),
            };
            let warning = (s.enabled && post.is_none() && s.channel.is_none()).then(|| {
                "Choose a Secret Santa channel in Settings before posting the sign-up.".to_string()
            });
            (
                s.enabled,
                json!(phase),
                dates(&s, next_draw),
                actions,
                warning,
            )
        }
        Err(err) => (
            super::super::on("VIZIER_SANTA", false),
            Value::Null,
            Value::Null,
            Actions::default(),
            Some(err.0),
        ),
    };
    let pair_rows = pairs
        .iter()
        .map(|pair| -> Result<Value, ApiError> {
            let gift = db.gift(pair.id).map_err(ApiError::internal)?;
            Ok(json!({
                "id": pair.id.to_string(),
                "santa": member_json(&panel, pair.santa, &pair.santa_name, ""),
                "giftee": member_json(&panel, pair.giftee, &pair.giftee_name, ""),
                "batch": pair.batch,
                "splice_eligible": pair.splice_eligible,
                "dm_sent": pair.dm_sent,
                "gift_saved": gift.is_some(),
                "gif": gift.as_ref().and_then(|gift| gift.gif.as_deref()),
                "updated_at": gift.map(|gift| gift.updated_at),
            }))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let failures = db
        .dm_failures()
        .map_err(ApiError::internal)?
        .into_iter()
        .map(|failure| {
            let name = entries
                .iter()
                .find(|entry| entry.user == failure.user)
                .map(|entry| entry.name.as_str())
                .or_else(|| {
                    pairs
                        .iter()
                        .find(|pair| pair.santa == failure.user)
                        .map(|pair| pair.santa_name.as_str())
                })
                .unwrap_or("Member");
            json!({
                "user": member_json(&panel, failure.user, name, ""),
                "step": failure.kind,
                "at": failure.at,
                "reason": failure.error,
            })
        })
        .collect::<Vec<_>>();
    let entrants = entries
        .into_iter()
        .map(|entry| {
            let mut row = member_json(&panel, entry.user, &entry.name, "");
            row["likes"] = json!(entry.likes);
            row["joined_at"] = json!(entry.joined_at);
            row["out"] = json!(entry.out);
            row["waiting"] = json!(waiting.contains(&entry.user));
            row
        })
        .collect::<Vec<_>>();
    let post_url = post.map(|post| {
        format!(
            "https://discord.com/channels/{}/{}/{}",
            post.guild_id, post.channel_id, post.message_id
        )
    });
    ok(json!({
        "enabled": enabled,
        "phase": phase,
        "dates": dates,
        "settings_error": settings_error,
        "posted": post_url.is_some(),
        "post_url": post_url,
        "actions": actions,
        "first_draw_done": first_draw_done,
        "first_draw_waiting": first_draw_waiting,
        "needs_santa": (close_draw_done || reveal_started) && !waiting.is_empty(),
        "entrants": entrants,
        "pairs": pair_rows,
        "failures": failures,
    }))
}

async fn admin_gift(Path(id): Path<i64>) -> ApiResult {
    let db = store_db()?;
    let bytes = tokio::task::spawn_blocking(move || {
        let db = db.lock();
        db.gift(id)?.map(|gift| db.read_gift(&gift)).transpose()
    })
    .await
    .map_err(ApiError::internal)?
    .map_err(ApiError::internal)?;
    bytes
        .map(image_response)
        .ok_or_else(|| ApiError::not_found("No saved drawing."))
}

fn context() -> Result<&'static serenity::client::Context, ApiError> {
    super::context().ok_or_else(|| {
        ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord isn't connected yet.".into(),
        )
    })
}

fn finish(result: crate::Result<()>, user: u64, key: &str, message: &str) -> ApiResult {
    result.map_err(|err| ApiError::bad(err.0))?;
    if let Err(err) = super::super::log_change(key, None, Some(message), user) {
        tracing::warn!(
            "Secret Santa: couldn't record admin action {}: {}",
            key,
            err
        );
    }
    ok(json!({ "ok": true, "message": message }))
}

async fn post_signup(Extension(Caller(user)): Extension<Caller>) -> ApiResult {
    finish(
        santa::post(context()?).await,
        user,
        "santa:post",
        "Posted the sign-up message.",
    )
}

async fn draw(Extension(Caller(user)): Extension<Caller>) -> ApiResult {
    finish(
        santa::draw(context()?).await,
        user,
        "santa:draw",
        "Names drawn. The bot will DM the assignments.",
    )
}

async fn nudge(Extension(Caller(user)): Extension<Caller>) -> ApiResult {
    finish(
        santa::nudge(context()?).await,
        user,
        "santa:nudge",
        "The bot will remind Santas who still need to save a gift.",
    )
}

async fn reveal(Extension(Caller(user)): Extension<Caller>) -> ApiResult {
    finish(
        santa::reveal(context()?).await,
        user,
        "santa:reveal",
        "The reveal has started. The bot is sending the gifts.",
    )
}

#[derive(Deserialize)]
struct Reassign {
    pair_id: String,
    santa_id: String,
}

async fn reassign(
    Extension(Caller(user)): Extension<Caller>,
    Json(body): Json<Reassign>,
) -> ApiResult {
    let pair = body
        .pair_id
        .parse::<i64>()
        .ok()
        .filter(|&id| id > 0)
        .ok_or_else(|| ApiError::bad("Choose an assignment."))?;
    let member = body
        .santa_id
        .parse::<u64>()
        .ok()
        .filter(|&id| id != 0)
        .ok_or_else(|| ApiError::bad("Choose a server member."))?;
    finish(
        santa::reassign(context()?, pair, member).await,
        user,
        "santa:reassign",
        &format!("Reassigned gift #{pair} to member {member}."),
    )
}

#[derive(Deserialize)]
struct Splice {
    pair_id: String,
    entrant_id: String,
}

async fn splice(Extension(Caller(user)): Extension<Caller>, Json(body): Json<Splice>) -> ApiResult {
    let pair = body
        .pair_id
        .parse::<i64>()
        .ok()
        .filter(|&id| id > 0)
        .ok_or_else(|| ApiError::bad("Choose a pair."))?;
    let entrant = body
        .entrant_id
        .parse::<u64>()
        .ok()
        .filter(|&id| id != 0)
        .ok_or_else(|| ApiError::bad("Choose a waiting entrant."))?;
    finish(
        santa::splice(context()?, pair, entrant).await,
        user,
        "santa:splice",
        &format!("Spliced member {entrant} into pair #{pair}."),
    )
}

/// The activity log records the action, without any drawing links or notes.
pub fn audit_entry(e: &super::super::AuditEntry) -> serde_json::Map<String, Value> {
    let label = match e.key.as_str() {
        "santa:post" => "Posted the sign-up message",
        "santa:draw" => "Drew names",
        "santa:nudge" => "Nudged Santas",
        "santa:reveal" => "Started the gift reveal",
        "santa:reassign" => "Reassigned a gift",
        "santa:splice" => "Spliced an entrant into a pair",
        _ => "Updated Secret Santa",
    };
    serde_json::Map::from_iter([
        ("label".into(), json!(label)),
        (
            "section".into(),
            json!({ "id": "santa", "title": "Secret Santa", "icon": "🎅" }),
        ),
        ("change".into(), json!(e.new)),
        ("old".into(), Value::Null),
        ("new".into(), Value::Null),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use axum::http::Request;
    use tower::ServiceExt;

    fn png(w: u32, h: u32) -> Vec<u8> {
        let mut bytes = Vec::new();
        // The random-looking pixels keep the route fixture bigger than the
        // panel's normal body limit even after PNG compression.
        let mut value = 1u32;
        let pixels: Vec<u8> = (0..w * h * 3)
            .map(|_| {
                value = value.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (value >> 24) as u8
            })
            .collect();
        PngEncoder::new(&mut bytes)
            .write_image(&pixels, w, h, ExtendedColorType::Rgb8)
            .expect("fixture PNG");
        bytes
    }

    #[test]
    fn validates_png_format_size_dimensions_and_pixels() {
        let original = png(8, 8);
        // Extra data after the image should never reach the stored PNG.
        let mut with_metadata = original.clone();
        with_metadata.extend_from_slice(b"Author: somebody");
        let clean = clean_png(&with_metadata).expect("valid PNG");
        assert_eq!(
            image::load_from_memory(&original).unwrap().into_rgb8(),
            image::load_from_memory(&clean).unwrap().into_rgb8()
        );
        assert!(!clean.ends_with(b"Author: somebody"));
        assert_eq!(clean_png(b"not a PNG"), Err(InvalidPng::WrongFormat));
        assert_eq!(clean_png(PNG_MAGIC), Err(InvalidPng::Broken));
        assert_eq!(clean_png(&vec![0; MAX_PNG + 1]), Err(InvalidPng::TooBig));
        assert_eq!(clean_png(&png(1001, 1)), Err(InvalidPng::Dimensions));
        assert_eq!(clean_png(&png(1, 1001)), Err(InvalidPng::Dimensions));
    }

    #[test]
    fn validates_and_normalizes_gif_urls() {
        assert_eq!(clean_gif(" \t\n "), Ok(None));
        for (input, normalized) in [
            ("  HTTPS://TENOR.COM/view/hi  ", "https://tenor.com/view/hi"),
            (
                "https://media.tenor.com/hello.gif",
                "https://media.tenor.com/hello.gif",
            ),
            ("https://giphy.com", "https://giphy.com/"),
            (
                "https://media1.giphy.com/a.gif",
                "https://media1.giphy.com/a.gif",
            ),
            ("https://i.giphy.com/a.gif", "https://i.giphy.com/a.gif"),
            (
                "https://img.media.tenor.com/a.gif",
                "https://img.media.tenor.com/a.gif",
            ),
        ] {
            assert_eq!(clean_gif(input), Ok(Some(normalized.into())), "{input}");
        }
        for url in [
            "http://tenor.com/view/hi",
            "https://example.com/hi",
            "https://giphy.com.evil.io/a.gif",
            "https://evilgiphy.com/a.gif",
            "https://.giphy.com/a.gif",
            "https://media..giphy.com/a.gif",
            "https://someone:secret@tenor.com/hi",
            "https://someone@tenor.com/hi",
            "https://@tenor.com/hi",
            "https://tenor.com:8080/hi",
            "https://tenor.com:443/hi",
            "https://tenor.com:/hi",
            "https://\n/tenor.com:443/hi",
            "javascript:alert(1)",
            "https:///tenor.com/hi",
            "tenor.com/hi",
        ] {
            assert_eq!(clean_gif(url), Err(INVALID_GIF), "{url}");
        }
        let base = "https://tenor.com/";
        let max = format!("{base}{}", "x".repeat(MAX_GIF_CHARS - base.len()));
        assert_eq!(clean_gif(&max), Ok(Some(max.clone())));
        assert_eq!(clean_gif(&format!("{max}x")), Err(INVALID_GIF));
        assert_eq!(
            clean_gif(&format!("{base}{}", "雪".repeat(40))),
            Err(INVALID_GIF)
        );
    }

    fn save_request(path: &str, png: &[u8], spliced: bool, gif: Option<&str>) -> Request<Body> {
        let mut body = b"--test-boundary\r\nContent-Disposition: form-data; name=\"png\"; filename=\"gift.png\"\r\nContent-Type: image/png\r\n\r\n".to_vec();
        body.extend_from_slice(png);
        body.extend_from_slice(
            b"\r\n--test-boundary\r\nContent-Disposition: form-data; name=\"note\"\r\n\r\nHappy Christmas!\r\n\
              --test-boundary\r\nContent-Disposition: form-data; name=\"show_ok\"\r\n\r\nfalse\r\n",
        );
        if spliced {
            body.extend_from_slice(
                b"--test-boundary\r\nContent-Disposition: form-data; name=\"spliced\"\r\n\r\ntrue\r\n",
            );
        }
        if let Some(gif) = gif {
            body.extend_from_slice(
                b"--test-boundary\r\nContent-Disposition: form-data; name=\"gif\"\r\n\r\n",
            );
            body.extend_from_slice(gif.as_bytes());
            body.extend_from_slice(b"\r\n");
        }
        body.extend_from_slice(b"--test-boundary--\r\n");
        Request::post(format!("{path}/gift"))
            .header(
                header::CONTENT_TYPE,
                "multipart/form-data; boundary=test-boundary",
            )
            .body(Body::from(body))
            .unwrap()
    }

    async fn get(app: &Router, path: &str) -> Response {
        app.clone()
            .oneshot(Request::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn token_routes_are_private_and_saving_stops_when_reveal_starts() {
        let workspace = tempfile::tempdir().unwrap();
        store::open(workspace.path().to_str().unwrap()).unwrap();
        let db = store::db().unwrap();
        let now = Utc::now().timestamp();
        let (pair, to_splice) = {
            let db = db.lock();
            db.join(4_001, "Mystery Santa", "Cider", now).unwrap();
            db.join(4_002, "Recipient", "Penguins", now).unwrap();
            db.join(4_003, "Other Person", "Presents", now).unwrap();
            assert_eq!(
                db.attempt_draw(
                    None,
                    "late 2026-12-10",
                    &[(4_001, 4_002), (4_002, 4_003), (4_003, 4_001)],
                    now,
                )
                .unwrap(),
                store::DrawResult::Drawn
            );
            (
                db.pair_for_giftee(4_002).unwrap().unwrap(),
                db.pair_for_giftee(4_003).unwrap().unwrap(),
            )
        };
        let app = super::super::tests::panel();
        let settings = [
            ("VIZIER_SANTA", "on"),
            ("VIZIER_SANTA_FIRST_DRAW", "2099-12-10 21:00"),
            ("VIZIER_SANTA_SIGNUP_CLOSES", "2099-12-14 23:59"),
            ("VIZIER_SANTA_GIFTS_DUE", "2099-12-23 23:59"),
            ("VIZIER_SANTA_REVEAL", "2099-12-25 10:00"),
            ("VIZIER_SANTA_NAMES_OUT", "2099-12-26 10:00"),
        ];
        for (key, value) in settings {
            super::super::super::set_for_test(key, Some(value));
        }

        let wrong = format!("/santa/{}", "a".repeat(43));
        let path = format!("/santa/{}", pair.token);
        for suffix in ["", "/state", "/gift"] {
            let res = get(&app, &format!("{wrong}{suffix}")).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND);
            assert_eq!(to_bytes(res.into_body(), 256).await.unwrap(), "Not found");
        }
        assert_eq!(
            app.clone()
                .oneshot(save_request(&wrong, b"not an image", false, None))
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        let page = get(&app, &path).await;
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(page.headers()[header::CACHE_CONTROL], "no-store, private");
        assert_eq!(page.headers()[header::REFERRER_POLICY], "no-referrer");
        let state = get(&app, &format!("{path}/state")).await;
        let raw = to_bytes(state.into_body(), 4096).await.unwrap();
        let data: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(data["name"], "Recipient");
        assert_eq!(data["likes"], "Penguins");
        assert!(!data.to_string().contains("Mystery Santa"));

        // The practice page opens with a made-up person and can never store anything.
        assert_eq!(get(&app, "/santa/practice").await.status(), StatusCode::OK);
        let practice = get(&app, "/santa/practice/state").await;
        let raw = to_bytes(practice.into_body(), 4096).await.unwrap();
        let data: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(data["practice"], true);
        assert!(data["gift"].is_null());
        assert_eq!(
            app.clone()
                .oneshot(save_request(
                    "/santa/practice",
                    b"not an image",
                    false,
                    None
                ))
                .await
                .unwrap()
                .status(),
            StatusCode::NOT_FOUND
        );
        assert!(!data.to_string().contains(&pair.token));

        let art = png(400, 400);
        assert!(art.len() > 256 * 1024);
        let rejected = app
            .clone()
            .oneshot(save_request(
                &path,
                &art,
                false,
                Some("https://evilgiphy.com/a.gif"),
            ))
            .await
            .unwrap();
        assert_eq!(rejected.status(), StatusCode::BAD_REQUEST);
        assert_eq!(
            rejected.headers()[header::CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
        assert_eq!(
            to_bytes(rejected.into_body(), 256).await.unwrap(),
            INVALID_GIF
        );
        assert!(db.lock().gift(pair.id).unwrap().is_none());
        assert!(!workspace.path().join(".runtime/santa").exists());

        let normalized_gif = "https://media.tenor.com/hello.gif";
        let res = app
            .clone()
            .oneshot(save_request(
                &path,
                &art,
                false,
                Some("  HTTPS://MEDIA.TENOR.COM/hello.gif  "),
            ))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let saved = get(&app, &format!("{path}/gift")).await;
        assert_eq!(saved.status(), StatusCode::OK);
        assert_eq!(saved.headers()[header::CONTENT_TYPE], "image/png");
        assert_eq!(saved.headers()[header::CACHE_CONTROL], "no-store, private");
        let saved = to_bytes(saved.into_body(), MAX_PNG).await.unwrap();
        assert_eq!(
            image::load_from_memory(&saved).unwrap().into_rgb8(),
            image::load_from_memory(&art).unwrap().into_rgb8()
        );
        let state = get(&app, &format!("{path}/state")).await;
        let raw = to_bytes(state.into_body(), 4096).await.unwrap();
        let data: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(data["gift"]["note"], "Happy Christmas!");
        assert_eq!(data["gift"]["show_ok"], false);
        assert_eq!(data["gift"]["gif"], normalized_gif);

        {
            let db = db.lock();
            db.join(4_004, "Late Entrant", "Paper stars", now).unwrap();
            assert!(db.splice(4_004, Some(to_splice.id), now).unwrap());
        }
        let spliced_path = format!("/santa/{}", to_splice.token);
        let state = get(&app, &format!("{spliced_path}/state")).await;
        let data: Value =
            serde_json::from_slice(&to_bytes(state.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(data["name"], "Late Entrant");
        assert_eq!(data["spliced"], true);
        let stale = app
            .clone()
            .oneshot(save_request(&spliced_path, &art, false, None))
            .await
            .unwrap();
        assert_eq!(stale.status(), StatusCode::CONFLICT);
        let data: Value =
            serde_json::from_slice(&to_bytes(stale.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(data["error"], CHANGED);
        let res = app
            .clone()
            .oneshot(save_request(&spliced_path, &art, true, Some("")))
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        let state = get(&app, &format!("{spliced_path}/state")).await;
        let data: Value =
            serde_json::from_slice(&to_bytes(state.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(data["gift"].get("gif"), Some(&Value::Null));

        let thumb = format!("/api/santa/gift/{}", pair.id);
        assert_eq!(get(&app, &thumb).await.status(), StatusCode::UNAUTHORIZED);
        let session = super::super::tests::session_for(super::super::tests::ADMIN);
        let response = app
            .clone()
            .oneshot(
                Request::get(&thumb)
                    .header(header::COOKIE, format!("mlci_panel={session}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let overview = app
            .clone()
            .oneshot(
                Request::get("/api/santa")
                    .header(header::COOKIE, format!("mlci_panel={session}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(overview.status(), StatusCode::OK);
        let data: Value =
            serde_json::from_slice(&to_bytes(overview.into_body(), 8192).await.unwrap()).unwrap();
        let pair_id = pair.id.to_string();
        let gift_row = data["pairs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["id"] == pair_id)
            .unwrap();
        assert_eq!(gift_row["gif"], normalized_gif);

        super::super::super::set_for_test("VIZIER_SANTA", Some("off"));
        let state = get(&app, &format!("{path}/state")).await;
        let data: Value =
            serde_json::from_slice(&to_bytes(state.into_body(), 4096).await.unwrap()).unwrap();
        assert_eq!(data["closed"], PAUSED);
        assert_eq!(data["editable"], false);
        assert_eq!(
            app.clone()
                .oneshot(save_request(&path, &art, false, None))
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        super::super::super::set_for_test("VIZIER_SANTA", Some("on"));

        let elapsed = [
            ("VIZIER_SANTA_FIRST_DRAW", "2000-12-10 21:00"),
            ("VIZIER_SANTA_SIGNUP_CLOSES", "2000-12-14 23:59"),
            ("VIZIER_SANTA_GIFTS_DUE", "2000-12-23 23:59"),
            ("VIZIER_SANTA_REVEAL", "2000-12-25 10:00"),
        ];
        for (key, value) in elapsed {
            super::super::super::set_for_test(key, Some(value));
        }
        assert_eq!(
            app.clone()
                .oneshot(save_request(&path, &art, false, None))
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        for (key, value) in settings {
            super::super::super::set_for_test(key, Some(value));
        }

        assert!(db.lock().claim(store::REVEAL_STARTED, now).unwrap());
        assert_eq!(
            app.oneshot(save_request(&path, &art, false, None))
                .await
                .unwrap()
                .status(),
            StatusCode::CONFLICT
        );
        for (key, _) in settings {
            super::super::super::set_for_test(key, None);
        }
    }
}
