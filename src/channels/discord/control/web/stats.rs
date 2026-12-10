//! Public server stats. Doomsday has a separate, short-lived snapshot.

mod data;
mod doomsday;
mod explore;
mod snapshot;

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::ops::Range;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use flate2::{Compression, write::GzEncoder};
use serenity::all::{
    ChannelType, Guild, GuildId, PermissionOverwrite, PermissionOverwriteType, Permissions, RoleId,
};
use tokio::sync::{Mutex, OnceCell};

use crate::channels::discord::control;

use super::{Panel, housecup};

const INDEX: &str = include_str!("../stats/index.html");
const MAX_IMAGE: usize = 512 * 1024;
const CDN: &str = "https://cdn.discordapp.com/";
const DOOMSDAY_TTL: Duration = Duration::from_secs(30);

fn enabled() -> bool {
    control::on("VIZIER_STATS", true)
}

fn hidden() -> HashSet<u64> {
    control::ids("VIZIER_STATS_HIDE")
        .into_iter()
        .filter(|&user| user != 0)
        .collect()
}

fn ttl() -> Duration {
    Duration::from_secs(control::number("VIZIER_STATS_CACHE_SECS", 300).clamp(30, 3600))
}

#[derive(Default)]
struct CachedGuild {
    name: String,
    members: u64,
    icon: Option<String>,
    people: Vec<CachedPerson>,
    channels: Vec<(u64, String)>,
}

struct CachedPerson {
    user: u64,
    name: String,
    avatar: String,
}

fn public_text(
    kind: ChannelType,
    base: Permissions,
    everyone: RoleId,
    overwrites: &[PermissionOverwrite],
) -> bool {
    if !matches!(kind, ChannelType::Text | ChannelType::News) {
        return false;
    }
    if base.contains(Permissions::ADMINISTRATOR) {
        return true;
    }
    let permissions = overwrites
        .iter()
        .find(|overwrite| overwrite.kind == PermissionOverwriteType::Role(everyone))
        .map_or(base, |overwrite| (base - overwrite.deny) | overwrite.allow);
    permissions.contains(Permissions::VIEW_CHANNEL)
}

fn public_channels(guild: &Guild) -> Vec<(u64, String)> {
    let everyone = RoleId::new(guild.id.get());
    let mut channels = guild.roles.get(&everyone).map_or_else(Vec::new, |role| {
        guild
            .channels
            .values()
            .filter(|channel| {
                public_text(
                    channel.kind,
                    role.permissions,
                    everyone,
                    &channel.permission_overwrites,
                )
            })
            .map(|channel| (channel.id.get(), channel.name.clone()))
            .collect()
    });
    channels.sort_unstable_by_key(|(channel, _)| *channel);
    channels
}

#[derive(PartialEq, Eq)]
struct Audience {
    guild: GuildId,
    hidden: HashSet<u64>,
    channels: Vec<(u64, String)>,
    doomsday: Option<Range<i64>>,
    squads_enabled: bool,
}

impl Audience {
    fn current() -> Option<Self> {
        let ctx = super::context()?;
        let guild = ctx.cache.guild(super::guild_id(ctx)?)?;
        let (deps, _) = super::bot_agent()?;
        let doomsday = doomsday::available(&deps.config.workspace);
        Some(Self {
            guild: guild.id,
            hidden: hidden(),
            channels: public_channels(&guild),
            squads_enabled: doomsday.is_some()
                && crate::channels::discord::doomsday::squads_enabled(),
            doomsday,
        })
    }
}

fn cached_guild(audience: &Audience) -> Option<CachedGuild> {
    let ctx = super::context()?;
    let guild = ctx.cache.guild(audience.guild)?;
    let people = guild
        .members
        .values()
        .filter(|member| !member.user.bot)
        .map(|member| CachedPerson {
            user: member.user.id.get(),
            name: member.display_name().to_string(),
            avatar: member.user.face(),
        })
        .collect();
    Some(CachedGuild {
        name: guild.name.clone(),
        members: guild.member_count,
        icon: guild.icon_url(),
        people,
        channels: audience.channels.clone(),
    })
}

/// IDs can also be pasted into a Discord display name or channel name.
static SNOWFLAKE: LazyLock<regex::Regex> =
    LazyLock::new(|| regex::Regex::new(r"[0-9]{15,}").expect("valid snowflake pattern"));

fn label(raw: &str) -> String {
    let clean: String = raw
        .chars()
        .filter(|ch| !ch.is_control())
        .take(100)
        .collect();
    SNOWFLAKE.replace_all(&clean, "…").trim().to_string()
}

struct Image {
    url: String,
    cached: OnceCell<Option<(&'static str, Bytes)>>,
}

impl Image {
    fn new(url: &str, kind: &str) -> Option<Self> {
        let path = url
            .strip_prefix(CDN)?
            .strip_prefix(kind)?
            .split('?')
            .next()?;
        let (owner, filename) = path.split_once('/')?;
        if owner.is_empty()
            || !owner.bytes().all(|b| b.is_ascii_digit())
            || filename.is_empty()
            || !filename
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._".contains(&b))
        {
            return None;
        }
        Some(Self {
            url: format!("{CDN}{kind}{path}?size=128"),
            cached: OnceCell::new(),
        })
    }

    async fn fetch(&self) -> Option<(&'static str, Bytes)> {
        static CLIENT: LazyLock<Option<reqwest::Client>> = LazyLock::new(|| {
            reqwest::Client::builder()
                .timeout(Duration::from_secs(5))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .ok()
        });
        let mut response = CLIENT
            .as_ref()?
            .get(&self.url)
            .send()
            .await
            .ok()?
            .error_for_status()
            .ok()?;
        let kind = match response
            .headers()
            .get(header::CONTENT_TYPE)?
            .to_str()
            .ok()?
        {
            "image/png" => "image/png",
            "image/webp" => "image/webp",
            "image/gif" => "image/gif",
            "image/jpeg" => "image/jpeg",
            _ => return None,
        };
        if response
            .content_length()
            .is_some_and(|n| n > MAX_IMAGE as u64)
        {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if bytes.len() + chunk.len() > MAX_IMAGE {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        Some((kind, bytes.into()))
    }

    async fn response(&self) -> Response {
        match self.cached.get_or_init(|| self.fetch()).await {
            Some((kind, bytes)) => body(kind, bytes.clone()),
            None => not_found(),
        }
    }
}

struct Snapshot {
    overview: Bytes,
    explore: Bytes,
    explore_gzip: Bytes,
    people: HashMap<String, Bytes>,
    avatars: HashMap<String, Image>,
    icon: Option<Image>,
}

fn gzip(bytes: &[u8]) -> std::io::Result<Bytes> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(bytes)?;
    encoder.finish().map(Bytes::from)
}

struct Entry<T> {
    at: Instant,
    audience: Arc<Audience>,
    snapshot: Option<Arc<T>>,
}

#[derive(Clone, Default)]
pub(super) struct Cache {
    overview: Arc<Mutex<Option<Entry<Snapshot>>>>,
    doomsday: Arc<Mutex<Option<Entry<DoomsdaySnapshot>>>>,
}

impl Cache {
    async fn get(&self, panel: Panel, audience: Arc<Audience>) -> Option<Arc<Snapshot>> {
        let mut entry = self.overview.clone().lock_owned().await;
        if let Some(current) = entry.as_ref().filter(|current| {
            let max_age = if current.snapshot.is_some() {
                ttl()
            } else {
                Duration::from_secs(5)
            };
            current.audience == audience && current.at.elapsed() < max_age
        }) {
            return current.snapshot.clone();
        }
        let (deps, _) = super::bot_agent()?;
        let workspace = deps.config.workspace.clone();
        let use_sqlite = deps.sqlite_conn.is_some();
        // Keep the lock in the refresh task even if the initiating request disconnects.
        tokio::spawn(async move {
            let leaves = if use_sqlite {
                snapshot::Leaves::Sqlite
            } else {
                snapshot::Leaves::Filesystem(panel.data.join_logs().await)
            };
            let filter = audience.clone();
            let computed =
                tokio::task::spawn_blocking(move || -> anyhow::Result<Option<Snapshot>> {
                    let Some(guild) = cached_guild(&filter) else {
                        return Ok(None);
                    };
                    let now = chrono::Utc::now().timestamp();
                    Ok(Some(snapshot::build(
                        guild,
                        &workspace,
                        leaves,
                        now,
                        &filter.hidden,
                        filter.doomsday.is_some(),
                    )?))
                })
                .await;
            let snapshot = match computed {
                Ok(Ok(snapshot)) => snapshot.map(Arc::new),
                Ok(Err(err)) => {
                    tracing::warn!(%err, "stats: could not build snapshot");
                    None
                }
                Err(err) => {
                    tracing::warn!(%err, "stats: snapshot task failed");
                    None
                }
            };
            *entry = Some(Entry {
                at: Instant::now(),
                audience,
                snapshot: snapshot.clone(),
            });
            snapshot
        })
        .await
        .ok()
        .flatten()
    }

    async fn get_doomsday(&self, audience: Arc<Audience>) -> Option<Arc<DoomsdaySnapshot>> {
        let mut entry = self.doomsday.clone().lock_owned().await;
        if let Some(current) = entry.as_ref().filter(|current| {
            let max_age = if current.snapshot.is_some() {
                DOOMSDAY_TTL
            } else {
                Duration::from_secs(5)
            };
            current.audience == audience && current.at.elapsed() < max_age
        }) {
            return current.snapshot.clone();
        }
        let (deps, _) = super::bot_agent()?;
        let workspace = deps.config.workspace.clone();
        let range = audience.doomsday.clone()?;
        // An abandoned poll must not discard a refresh other clients are waiting for.
        tokio::spawn(async move {
            let at = Instant::now();
            let filter = audience.clone();
            let computed = tokio::task::spawn_blocking(move || {
                let Some(guild) = cached_guild(&filter) else {
                    return Ok(None);
                };
                DoomsdaySnapshot::build(
                    guild,
                    &workspace,
                    range,
                    chrono::Utc::now().timestamp(),
                    &filter.hidden,
                    filter.squads_enabled,
                )
            })
            .await;
            let snapshot = match computed {
                Ok(Ok(snapshot)) => snapshot.map(Arc::new),
                Ok(Err(err)) => {
                    tracing::warn!(%err, "stats: could not build Doomsday snapshot");
                    None
                }
                Err(err) => {
                    tracing::warn!(%err, "stats: Doomsday snapshot task failed");
                    None
                }
            };
            *entry = Some(Entry {
                at,
                audience,
                snapshot: snapshot.clone(),
            });
            snapshot
        })
        .await
        .ok()
        .flatten()
    }
}

fn current_audience() -> Result<Arc<Audience>, StatusCode> {
    if !enabled() {
        return Err(StatusCode::NOT_FOUND);
    }
    Audience::current()
        .map(Arc::new)
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)
}

fn confirm_audience(audience: &Audience) -> Result<(), StatusCode> {
    if !enabled() {
        return Err(StatusCode::NOT_FOUND);
    }
    if Audience::current().as_ref() != Some(audience) {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    Ok(())
}

async fn snapshot(panel: Panel) -> Result<Arc<Snapshot>, StatusCode> {
    let audience = current_audience()?;
    let result = panel.stats.clone().get(panel, audience.clone()).await;
    confirm_audience(&audience)?;
    result.ok_or(StatusCode::SERVICE_UNAVAILABLE)
}

struct DoomsdaySnapshot {
    event: doomsday::Event,
    json: Bytes,
}

impl DoomsdaySnapshot {
    fn build(
        guild: CachedGuild,
        workspace: &str,
        range: Range<i64>,
        now: i64,
        hidden: &HashSet<u64>,
        squads_enabled: bool,
    ) -> anyhow::Result<Option<Self>> {
        let (people, _) = snapshot::people(guild.people, &data::Data::default(), hidden);
        let Some(event) = doomsday::read(
            workspace,
            range,
            now,
            hidden,
            &people,
            &guild.channels,
            squads_enabled,
        )?
        else {
            return Ok(None);
        };
        let json = serde_json::to_vec(&event)?.into();
        Ok(Some(Self { event, json }))
    }

    fn response(&self) -> Response {
        body("application/json", self.json.clone())
    }

    fn player(&self, handle: &str) -> serde_json::Result<Option<Bytes>> {
        self.event
            .member(handle)
            .map(|member| serde_json::to_vec(member).map(Bytes::from))
            .transpose()
    }

    fn person(&self, handle: &str, original: &Bytes) -> serde_json::Result<Option<Bytes>> {
        let Some(member) = self.event.member(handle) else {
            return Ok(None);
        };
        let mut person: serde_json::Value = serde_json::from_slice(original)?;
        person["doomsday"] = serde_json::to_value(member)?;
        person["doomsday"]["cards"] =
            serde_json::to_value(member.held_cards().collect::<Vec<_>>())?;
        Ok(Some(serde_json::to_vec(&person)?.into()))
    }
}

fn response_error(status: StatusCode) -> Response {
    let mut response = match status {
        StatusCode::NOT_FOUND => body(
            "application/json",
            Bytes::from_static(br#"{"error":"Not found."}"#),
        ),
        _ => body(
            "application/json",
            Bytes::from_static(br#"{"error":"Stats are temporarily unavailable."}"#),
        ),
    };
    *response.status_mut() = status;
    response
}

fn not_found() -> Response {
    response_error(StatusCode::NOT_FOUND)
}

fn body(kind: &'static str, bytes: Bytes) -> Response {
    let mut response = Response::new(Body::from(bytes));
    let headers = response.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static(kind));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    response
}

fn file(kind: &'static str, contents: &'static str) -> Response {
    if enabled() {
        super::asset(kind, Cow::Borrowed(contents))
    } else {
        not_found()
    }
}

async fn server_json(State(panel): State<Panel>) -> Response {
    match snapshot(panel).await {
        Ok(stats) => body("application/json", stats.overview.clone()),
        Err(status) => response_error(status),
    }
}

async fn doomsday_snapshot(panel: &Panel) -> Result<Arc<DoomsdaySnapshot>, StatusCode> {
    let audience = current_audience()?;
    if audience.doomsday.is_none() {
        return Err(StatusCode::NOT_FOUND);
    }
    let result = panel.stats.get_doomsday(audience.clone()).await;
    confirm_audience(&audience)?;
    result.ok_or(StatusCode::SERVICE_UNAVAILABLE)
}

async fn doomsday_json(State(panel): State<Panel>) -> Response {
    match doomsday_snapshot(&panel).await {
        Ok(snapshot) => snapshot.response(),
        Err(status) => response_error(status),
    }
}

async fn doomsday_player_json(State(panel): State<Panel>, Path(key): Path<String>) -> Response {
    let Some(handle) = key
        .strip_suffix(".json")
        .filter(|handle| handle_shaped(handle))
    else {
        return not_found();
    };
    let snapshot = match doomsday_snapshot(&panel).await {
        Ok(snapshot) => snapshot,
        Err(status) => return response_error(status),
    };
    match snapshot.player(handle) {
        Ok(Some(bytes)) => body("application/json", bytes),
        Ok(None) => not_found(),
        Err(err) => {
            tracing::warn!(%err, "stats: could not serialize a Doomsday player");
            response_error(StatusCode::SERVICE_UNAVAILABLE)
        }
    }
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    let mut wildcard = false;
    for value in headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|value| value.to_str().ok())
    {
        for entry in value.split(',') {
            let (encoding, params) = entry.split_once(';').unwrap_or((entry, ""));
            let quality = params
                .split(';')
                .filter_map(|param| param.trim().split_once('='))
                .find(|(name, _)| name.trim().eq_ignore_ascii_case("q"))
                .map_or(1.0, |(_, value)| value.trim().parse::<f64>().unwrap_or(0.0));
            if encoding.trim().eq_ignore_ascii_case("gzip") {
                return quality > 0.0 && quality <= 1.0;
            }
            if encoding.trim() == "*" {
                wildcard = quality > 0.0 && quality <= 1.0;
            }
        }
    }
    wildcard
}

async fn explore_json(State(panel): State<Panel>, headers: HeaderMap) -> Response {
    let stats = match snapshot(panel).await {
        Ok(stats) => stats,
        Err(status) => return response_error(status),
    };
    let compressed = accepts_gzip(&headers);
    let mut response = body(
        "application/json",
        if compressed {
            stats.explore_gzip.clone()
        } else {
            stats.explore.clone()
        },
    );
    let headers = response.headers_mut();
    headers.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    if compressed {
        headers.insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
    }
    response
}

fn handle_shaped(key: &str) -> bool {
    key.len() < 24 && housecup::handle_shaped(key) && !SNOWFLAKE.is_match(key)
}

async fn person_page(State(panel): State<Panel>, Path(key): Path<String>) -> Response {
    if !handle_shaped(&key) {
        return not_found();
    }
    match snapshot(panel).await {
        Ok(stats) if stats.people.contains_key(&key) => file("text/html; charset=utf-8", INDEX),
        Ok(_) => not_found(),
        Err(status) => response_error(status),
    }
}

async fn person_json(State(panel): State<Panel>, Path(key): Path<String>) -> Response {
    let Some(key) = key.strip_suffix(".json").filter(|key| handle_shaped(key)) else {
        return not_found();
    };
    let audience = match current_audience() {
        Ok(audience) => audience,
        Err(status) => return response_error(status),
    };
    let cache = panel.stats.clone();
    let stats = cache.get(panel, audience.clone()).await;
    if let Err(status) = confirm_audience(&audience) {
        return response_error(status);
    }
    let Some(stats) = stats else {
        return response_error(StatusCode::SERVICE_UNAVAILABLE);
    };
    let Some(original) = stats.people.get(key) else {
        return not_found();
    };
    if audience.doomsday.is_none() {
        return body("application/json", original.clone());
    }
    let event = cache.get_doomsday(audience.clone()).await;
    if let Err(status) = confirm_audience(&audience) {
        return response_error(status);
    }
    let bytes = event
        .and_then(|event| match event.person(key, original) {
            Ok(body) => body,
            Err(err) => {
                tracing::warn!(%err, "stats: could not add Doomsday member stats");
                None
            }
        })
        .unwrap_or_else(|| original.clone());
    body("application/json", bytes)
}

async fn avatar(State(panel): State<Panel>, Path(key): Path<String>) -> Response {
    if !handle_shaped(&key) {
        return not_found();
    }
    match snapshot(panel).await {
        Ok(stats) => match stats.avatars.get(&key) {
            Some(image) => image.response().await,
            None => not_found(),
        },
        Err(status) => response_error(status),
    }
}

async fn icon(State(panel): State<Panel>) -> Response {
    match snapshot(panel).await {
        Ok(stats) => match stats.icon.as_ref() {
            Some(image) => image.response().await,
            None => not_found(),
        },
        Err(status) => response_error(status),
    }
}

pub(super) fn routes() -> Router<Panel> {
    Router::new()
        .route(
            "/stats",
            get(|| async { file("text/html; charset=utf-8", INDEX) }),
        )
        .route("/stats/u/{handle}", get(person_page))
        .route("/stats/api/server.json", get(server_json))
        .route("/stats/api/doomsday.json", get(doomsday_json))
        .route(
            "/stats/api/doomsday/player/{key}",
            get(doomsday_player_json),
        )
        .route("/stats/api/explore.json", get(explore_json))
        .route("/stats/api/u/{key}", get(person_json))
        .route("/stats/avatar/{handle}", get(avatar))
        .route("/stats/icon", get(icon))
        .route(
            "/stats/style.css",
            get(|| async {
                file(
                    "text/css; charset=utf-8",
                    include_str!("../stats/style.css"),
                )
            }),
        )
        .route(
            "/stats/overview.js",
            get(|| async {
                file(
                    "text/javascript; charset=utf-8",
                    include_str!("../stats/overview.js"),
                )
            }),
        )
        .route(
            "/stats/explore.css",
            get(|| async {
                file(
                    "text/css; charset=utf-8",
                    include_str!("../stats/explore.css"),
                )
            }),
        )
        .route(
            "/stats/explore.js",
            get(|| async {
                file(
                    "text/javascript; charset=utf-8",
                    include_str!("../stats/explore.js"),
                )
            }),
        )
        .route(
            "/stats/doomsday.js",
            get(|| async {
                file(
                    "text/javascript; charset=utf-8",
                    include_str!("../stats/doomsday.js"),
                )
            }),
        )
        .route(
            "/stats/doomsday.css",
            get(|| async {
                file(
                    "text/css; charset=utf-8",
                    include_str!("../stats/doomsday.css"),
                )
            }),
        )
        .route(
            "/stats/doomsday-rules.js",
            get(|| async {
                file(
                    "text/javascript; charset=utf-8",
                    include_str!("../stats/doomsday-rules.js"),
                )
            }),
        )
        .route(
            "/stats/doomsday-rules.css",
            get(|| async {
                file(
                    "text/css; charset=utf-8",
                    include_str!("../stats/doomsday-rules.css"),
                )
            }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::channels::discord::month::testing::Month;

    #[test]
    fn stats_visibility_uses_only_the_everyone_role() {
        let everyone = RoleId::new(1);
        let view = Permissions::VIEW_CHANNEL;
        let empty = Permissions::empty();
        let overwrite = |role, allow, deny| PermissionOverwrite {
            kind: PermissionOverwriteType::Role(role),
            allow,
            deny,
        };
        let deny = overwrite(everyone, empty, view);
        let allow = overwrite(everyone, view, empty);
        let other = overwrite(RoleId::new(2), view, empty);
        assert!(public_text(ChannelType::Text, view, everyone, &[]));
        assert!(!public_text(ChannelType::Text, empty, everyone, &[]));
        assert!(!public_text(
            ChannelType::Text,
            view,
            everyone,
            &[deny.clone(), other]
        ));
        assert!(public_text(ChannelType::News, empty, everyone, &[allow]));
        assert!(!public_text(ChannelType::Voice, view, everyone, &[]));
        assert!(!public_text(
            ChannelType::PrivateThread,
            view,
            everyone,
            &[]
        ));
        assert!(public_text(
            ChannelType::Text,
            Permissions::ADMINISTRATOR,
            everyone,
            &[deny]
        ));
    }

    #[test]
    fn stats_controls_parse_hide_list_and_clamp_ttl() {
        let mut settings = Month::off();
        settings.set("VIZIER_STATS_HIDE", " 123456789012345678 ,oops,0, 42,42, ");
        assert_eq!(hidden(), HashSet::from([123456789012345678, 42]));
        settings.set("VIZIER_STATS_CACHE_SECS", "5");
        assert_eq!(ttl().as_secs(), 30);
        settings.set("VIZIER_STATS_CACHE_SECS", "90000");
        assert_eq!(ttl().as_secs(), 3600);
        settings.set("VIZIER_STATS", "off");
        assert_eq!(
            file("text/html; charset=utf-8", INDEX).status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn stats_gzip_respects_encoding_preferences() {
        let mut headers = HeaderMap::new();
        assert!(!accepts_gzip(&headers));
        headers.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("br, gzip;q=0.5"),
        );
        assert!(accepts_gzip(&headers));
        headers.insert(
            header::ACCEPT_ENCODING,
            HeaderValue::from_static("br, *;q=0.5, gzip;q=0"),
        );
        assert!(!accepts_gzip(&headers));
    }
}
