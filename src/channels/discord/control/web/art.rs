//! Private canvas links and the one-time Discord upload for `/art`.

use axum::Json;
use axum::Router;
use axum::extract::{DefaultBodyLimit, FromRequest, Path, Request};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum_extra::extract::Multipart;
use chrono::Utc;
use serde_json::json;

use super::super::super::art::{self, PostError};
use super::super::super::art_store::{self as store, Lookup};
use super::santa::{
    MAX_UPLOAD, bad_upload, canvas_page, canvas_rate_limit, canvas_script, clean_png, private,
    unknown, upload_error, valid_token,
};
use super::{Panel, context};

const PAGE_HTML: &str = include_str!("../ui/art.html");
const POSTED: &str = "Your drawing was posted.";
const UNAVAILABLE: &str = "The drawing page couldn't be loaded. Try again in a moment.";

/// The token is the only credential. These routes do not use the panel session.
pub fn routes() -> Router<Panel> {
    Router::new()
        .route("/art/{token}", get(page))
        .route("/art/{token}/state", get(state))
        .route(
            "/art/{token}/post",
            post(save).layer(DefaultBodyLimit::max(MAX_UPLOAD)),
        )
        .route_layer(middleware::from_fn(rate_limit))
        .route(
            "/art/app.js",
            get(|| async { private(canvas_script().await) }),
        )
}

async fn rate_limit(req: Request, next: Next) -> Response {
    private(canvas_rate_limit(req, next, "art").await)
}

fn message(status: StatusCode, words: &'static str) -> Response {
    private((status, words).into_response())
}

fn expired() -> Response {
    message(StatusCode::GONE, PostError::Expired.message())
}

fn lookup(token: &str) -> Result<(&'static store::Store, Lookup), Box<Response>> {
    let db = store::db()
        .filter(|_| valid_token(token))
        .ok_or_else(|| Box::new(unknown()))?;
    match db.lookup(token, Utc::now().timestamp()) {
        Ok(Lookup::Missing) => Err(Box::new(unknown())),
        Ok(Lookup::Expired) => Err(Box::new(expired())),
        Ok(canvas) => Ok((db, canvas)),
        Err(_) => {
            tracing::warn!("art canvas store lookup failed");
            Err(Box::new(message(
                StatusCode::SERVICE_UNAVAILABLE,
                UNAVAILABLE,
            )))
        }
    }
}

async fn page(Path(token): Path<String>) -> Response {
    match lookup(&token) {
        Ok(_) => canvas_page("art.html", PAGE_HTML),
        Err(res) => *res,
    }
}

async fn state(Path(token): Path<String>) -> Response {
    let (_, canvas) = match lookup(&token) {
        Ok(canvas) => canvas,
        Err(res) => return *res,
    };
    let destination = art::channel_id().get();
    let (guild, channel, editable, url, notice) = match canvas {
        Lookup::Posted(post) => (
            post.guild,
            post.channel,
            false,
            Some(post.url()),
            Some(POSTED),
        ),
        Lookup::Unconfirmed { guild } => (
            guild,
            destination,
            false,
            None,
            Some(PostError::Unconfirmed.message()),
        ),
        Lookup::Open { guild } | Lookup::Posting { guild } => {
            let enabled = art::enabled();
            let notice = (!enabled).then_some(PostError::Disabled.message());
            (guild, destination, enabled, None, notice)
        }
        Lookup::Missing => return unknown(),
        Lookup::Expired => return expired(),
    };
    // Discord IDs are strings so the browser never rounds them.
    private(
        Json(json!({
            "guild": guild.to_string(),
            "art_channel": channel.to_string(),
            "editable": editable,
            "message_url": url,
            "message": notice,
        }))
        .into_response(),
    )
}

async fn upload(req: Request) -> Result<Vec<u8>, Box<Response>> {
    let mut form = Multipart::from_request(req, &())
        .await
        .map_err(|_| bad_upload())?;
    let field = form
        .next_field()
        .await
        .map_err(upload_error)?
        .filter(|field| field.name() == Some("png"))
        .ok_or_else(bad_upload)?;
    let bytes = field.bytes().await.map_err(upload_error)?;
    if form.next_field().await.map_err(upload_error)?.is_some() {
        return Err(bad_upload());
    }
    Ok(bytes.to_vec())
}

fn posted(url: String) -> Response {
    private(Json(json!({ "message_url": url, "message": POSTED })).into_response())
}

fn post_error(err: PostError) -> Response {
    match err {
        PostError::Unknown => unknown(),
        PostError::Expired => expired(),
        PostError::AlreadyPosted(url) => posted(url),
        PostError::Busy => message(StatusCode::CONFLICT, err.message()),
        PostError::Cooldown => message(StatusCode::TOO_MANY_REQUESTS, err.message()),
        PostError::Disabled | PostError::Permission(_) => {
            message(StatusCode::FORBIDDEN, err.message())
        }
        PostError::Failed | PostError::Unconfirmed => {
            message(StatusCode::SERVICE_UNAVAILABLE, err.message())
        }
    }
}

async fn save(Path(token): Path<String>, req: Request) -> Response {
    let (db, canvas) = match lookup(&token) {
        Ok(canvas) => canvas,
        Err(res) => return *res,
    };
    if !art::enabled() {
        return post_error(PostError::Disabled);
    }
    match canvas {
        Lookup::Posted(post) => return posted(post.url()),
        Lookup::Posting { .. } => return post_error(PostError::Busy),
        Lookup::Unconfirmed { .. } => return post_error(PostError::Unconfirmed),
        _ => (),
    }
    let raw = match upload(req).await {
        Ok(bytes) => bytes,
        Err(res) => return *res,
    };
    let png = match tokio::task::spawn_blocking(move || clean_png(&raw)).await {
        Ok(Ok(png)) => png,
        Ok(Err(err)) => return err.response(),
        Err(_) => return post_error(PostError::Failed),
    };
    let Some(ctx) = context() else {
        return message(
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord isn't connected. Try again in a moment.",
        );
    };
    match art::post(ctx, db, &token, png).await {
        Ok(url) => posted(url),
        Err(err) => post_error(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::{Body, to_bytes};
    use axum::http::header;
    use image::{ExtendedColorType, ImageEncoder, codecs::png::PngEncoder};
    use serde_json::Value;
    use tower::ServiceExt;

    fn upload_request(path: &str, png: &[u8]) -> Request {
        let mut body = b"--art-test\r\nContent-Disposition: form-data; name=\"png\"; filename=\"art.png\"\r\nContent-Type: image/png\r\n\r\n".to_vec();
        body.extend_from_slice(png);
        body.extend_from_slice(b"\r\n--art-test--\r\n");
        Request::post(format!("{path}/post"))
            .header(
                header::CONTENT_TYPE,
                "multipart/form-data; boundary=art-test",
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

    async fn assert_plain(res: Response, status: StatusCode, words: &str) {
        assert_eq!(res.status(), status);
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store, private");
        assert_eq!(
            res.headers()[header::CONTENT_TYPE],
            "text/plain; charset=utf-8"
        );
        assert_eq!(to_bytes(res.into_body(), 256).await.unwrap(), words);
    }

    #[tokio::test]
    async fn art_canvas_routes_are_private_and_validate_posts() {
        let workspace = tempfile::tempdir().unwrap();
        store::open(workspace.path().to_str().unwrap()).unwrap();
        let db = store::db().unwrap();
        let now = Utc::now().timestamp();
        let issue = |user, at| match db.issue(user, 11, 42, at).unwrap() {
            store::Issue::Open(token) => token,
            _ => panic!("new test canvas must be open"),
        };
        let old_path = format!("/art/{}", issue(2, now - 24 * 3600 - 1));
        let token = issue(1, now);
        let path = format!("/art/{token}");
        let app = super::super::tests::panel();
        super::super::super::set_for_test("VIZIER_ART", Some("on"));

        let missing_path = format!("/art/{}", "a".repeat(43));
        for (base, status, words) in [
            (missing_path, StatusCode::NOT_FOUND, "Not found"),
            (
                old_path,
                StatusCode::GONE,
                "This link has expired. Use /art again.",
            ),
        ] {
            assert_plain(get(&app, &base).await, status, words).await;
            assert_plain(get(&app, &format!("{base}/state")).await, status, words).await;
            let res = app
                .clone()
                .oneshot(upload_request(&base, b"bad PNG"))
                .await
                .unwrap();
            assert_plain(res, status, words).await;
        }

        let page = get(&app, &path).await;
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(page.headers()[header::CACHE_CONTROL], "no-store, private");
        assert_eq!(page.headers()[header::REFERRER_POLICY], "no-referrer");
        assert_eq!(page.headers()["x-robots-tag"], "noindex, nofollow");
        let santa_page = get(&app, "/santa/practice").await;
        assert_eq!(
            page.headers()[header::CONTENT_SECURITY_POLICY],
            santa_page.headers()[header::CONTENT_SECURITY_POLICY]
        );
        let html = to_bytes(page.into_body(), 32 * 1024).await.unwrap();
        let html = std::str::from_utf8(&html).unwrap();
        assert!(html.contains("Draw something") && html.contains("/art/app.js"));
        assert!(!html.contains(&token));

        let script = get(&app, "/art/app.js").await;
        assert_eq!(script.status(), StatusCode::OK);
        assert_eq!(
            script.headers()[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );
        let santa_script = get(&app, "/assets/santa.js").await;
        assert_eq!(
            to_bytes(script.into_body(), 256 * 1024).await.unwrap(),
            to_bytes(santa_script.into_body(), 256 * 1024)
                .await
                .unwrap()
        );

        let state = get(&app, &format!("{path}/state")).await;
        let data: Value =
            serde_json::from_slice(&to_bytes(state.into_body(), 256).await.unwrap()).unwrap();
        assert_eq!(data["editable"], true);
        assert_eq!(data["guild"], "11");
        assert!(
            data["art_channel"]
                .as_str()
                .unwrap()
                .parse::<u64>()
                .unwrap()
                > 0
        );

        let bad = app
            .clone()
            .oneshot(upload_request(&path, b"bad PNG"))
            .await
            .unwrap();
        assert_eq!(bad.status(), StatusCode::BAD_REQUEST);
        let data: Value =
            serde_json::from_slice(&to_bytes(bad.into_body(), 256).await.unwrap()).unwrap();
        assert_eq!(data["error"], "Please save a PNG drawing.");

        for size in [3 * 1024 * 1024 + 1, MAX_UPLOAD + 1] {
            let large = app
                .clone()
                .oneshot(upload_request(&path, &vec![0; size]))
                .await
                .unwrap();
            assert_eq!(large.status(), StatusCode::PAYLOAD_TOO_LARGE);
            let data: Value =
                serde_json::from_slice(&to_bytes(large.into_body(), 256).await.unwrap()).unwrap();
            assert_eq!(data["error"], "Pictures can be at most 3 MB.");
        }

        let mut png = Vec::new();
        PngEncoder::new(&mut png)
            .write_image(&[0, 0, 0], 1, 1, ExtendedColorType::Rgb8)
            .unwrap();
        let disconnected = app
            .clone()
            .oneshot(upload_request(&path, &png))
            .await
            .unwrap();
        assert_plain(
            disconnected,
            StatusCode::SERVICE_UNAVAILABLE,
            "Discord isn't connected. Try again in a moment.",
        )
        .await;
        assert_eq!(db.lookup(&token, now).unwrap(), Lookup::Open { guild: 11 });

        super::super::super::set_for_test("VIZIER_ART", Some("off"));
        let off = app
            .clone()
            .oneshot(upload_request(&path, &png))
            .await
            .unwrap();
        let disabled = PostError::Disabled.message();
        assert_plain(off, StatusCode::FORBIDDEN, disabled).await;
        let state = get(&app, &format!("{path}/state")).await;
        let data: Value =
            serde_json::from_slice(&to_bytes(state.into_body(), 256).await.unwrap()).unwrap();
        assert_eq!(data["editable"], false);
        assert_eq!(data["message"], disabled);
        assert_eq!(db.lookup(&token, now).unwrap(), Lookup::Open { guild: 11 });

        super::super::super::set_for_test("VIZIER_ART", Some("on"));
        assert!(matches!(
            db.claim(&token, now).unwrap(),
            store::Claim::Claimed(_)
        ));
        let waiting = app
            .clone()
            .oneshot(upload_request(&path, &png))
            .await
            .unwrap();
        assert_plain(waiting, StatusCode::CONFLICT, PostError::Busy.message()).await;
        db.finish(
            &token,
            store::Post {
                guild: 11,
                channel: 84,
                message: 54,
            },
            now,
        )
        .unwrap();
        let saved = app
            .clone()
            .oneshot(upload_request(&path, &png))
            .await
            .unwrap();
        assert_eq!(saved.status(), StatusCode::OK);
        let data: Value =
            serde_json::from_slice(&to_bytes(saved.into_body(), 256).await.unwrap()).unwrap();
        let url = "https://discord.com/channels/11/84/54";
        assert_eq!(data, json!({ "message_url": url, "message": POSTED }));
        let read_only = get(&app, &format!("{path}/state")).await;
        let data: Value =
            serde_json::from_slice(&to_bytes(read_only.into_body(), 256).await.unwrap()).unwrap();
        assert_eq!(
            data,
            json!({ "guild": "11", "art_channel": "84", "editable": false, "message_url": url, "message": POSTED })
        );
        super::super::super::set_for_test("VIZIER_ART", None);
    }
}
