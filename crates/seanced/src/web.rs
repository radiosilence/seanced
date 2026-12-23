//! The web UI: server-rendered HTML patched over SSE by Datastar.
//!
//! Each tab in the nav is a module under [`page`], drawn by its own template
//! under `templates/<tab>/` within the shared document ([`layout`]). A page
//! says what it shows and when that changes, and askamastar sends an open one
//! the elements that differ. Markup comes from templates and the kit's
//! components alone, so every value in it is escaped exactly once, where a
//! template writes it.
//!
//! Every route but sign-in, the probe and the static assets sits behind the
//! session layer, which wraps the router whole so a route added later is
//! protected by construction.

use std::sync::Arc;

use askama::Template;
use askama_datastar::{Asset, Csp, ElementPatchMode, Html, SecurityHeaders};
use askamastar::RouterExt as _;
use axum::Router;
use axum::body::Bytes;
use axum::extract::Request;
use axum::middleware::Next;
use axum::response::sse::Event;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use koan_kit_web as kit;

use crate::App;
use crate::auth::session::Sessions;
use crate::config::Config;

mod asked;
#[cfg(all(test, unix))]
mod cost;
#[cfg(test)]
mod escaping;
#[cfg(test)]
mod fixture;
mod layout;
mod page;
mod peer;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod typed;

#[derive(Clone)]
pub struct UiState {
    pub app: Arc<App>,
    pub config: Arc<Config>,
    pub sessions: Sessions,
    pub http: reqwest::Client,
    library: page::library::Runs,
    /// What pages show of the library.
    shelf: page::library::shelf::Shelf,
    /// Album art previewed and not yet applied.
    art: page::library::art::ArtStash,
    /// This account's own share listing, read from the index.
    own: page::browse::Own,
    /// What is asked of peers and the server about them.
    peers: peer::Peers,
}

/// Every route the UI answers, in one place: the pages, and the actions they
/// post to, each in the module named after its tab.
pub fn router(app: Arc<App>) -> Router {
    let state = UiState::new(app);
    page::library::resume(&state);
    routes(state)
}

impl UiState {
    fn new(app: Arc<App>) -> Self {
        Self {
            config: app.cfg.clone(),
            sessions: Sessions::new(app.db.clone()),
            app,
            http: reqwest::Client::new(),
            library: page::library::Runs::new(),
            shelf: Default::default(),
            art: Default::default(),
            own: Default::default(),
            peers: Default::default(),
        }
    }
}

fn routes(state: UiState) -> Router {
    use axum::extract::DefaultBodyLimit;
    use page::{
        activity::Activity, bans, bans::Bans, browse, browse::Browse, chat, chat::Chat, downloads,
        downloads::Downloads, downloads::job::Job, library, library::Library, profile,
        profile::Profile, search, search::Search, settings, settings::Settings, triage::Triage,
        uploads, uploads::Uploads, wishlist, wishlist::Wishlist,
    };

    let pages = Router::new()
        .page::<Downloads>()
        .page::<Job>()
        .page::<Search>()
        .page::<Browse>()
        .page::<Chat>()
        .page::<Library>()
        .page::<Profile>()
        .page::<Uploads>()
        .page::<Activity>()
        .page::<Bans>()
        .page::<Settings>()
        .page::<Triage>()
        .page::<Wishlist>();
    // These take a picture, which may be larger than what is posted otherwise.
    let save = Router::new()
        .handle(profile::save)
        .layer(DefaultBodyLimit::max(profile::MAX_UPLOAD));
    let art_preview = Router::new()
        .handle(library::art::art_preview)
        .layer(DefaultBodyLimit::max(crate::art::MAX_BYTES + (1 << 20)));
    let actions = Router::new()
        .handle(layout::account)
        .handle(layout::reconnect)
        .handle(peer::set_ban)
        .handle(chat::say)
        .handle(chat::join)
        .handle(chat::leave)
        .handle(chat::add_buddy)
        .handle(chat::set_buddy)
        .handle(profile::refresh)
        .handle(profile::picture)
        .handle(browse::refresh)
        .handle(library::releases::releases)
        .handle(library::releases::find_releases)
        .handle(library::art::art_form)
        .handle(library::art::cover)
        .handle(library::art::pending_art)
        .handle(library::dismiss)
        .handle(library::plan::edit::edit_form)
        .handle(library::plan::edit::batch_form)
        .handle(library::plan::preview)
        .handle(library::run::start::apply)
        .handle(library::run::start::keep)
        .handle(library::run::start::convert)
        .handle(library::run::start::doubles)
        .handle(library::run::start::clear)
        .handle(browse::downloads::download_files)
        .handle(browse::downloads::download_file)
        .handle(browse::downloads::download_tree)
        .handle(search::actions::download)
        .handle(search::actions::pin)
        .handle(search::actions::close)
        .handle(search::actions::again)
        .handle(search::actions::close_unpinned)
        .handle(downloads::steps::import_url)
        .handle(downloads::steps::act)
        .handle(downloads::steps::resolve)
        .handle(downloads::steps::use_release)
        .handle(downloads::disclosures::spectrogram)
        .handle(downloads::sources::sources)
        .handle(downloads::disclosures::files)
        .handle(downloads::disclosures::pick)
        .handle(downloads::disclosures::pick_files)
        .handle(downloads::disclosures::compare)
        .handle(uploads::cancel)
        .handle(bans::ban)
        .handle(bans::unban)
        .handle(bans::ban_matching)
        .handle(bans::unban_matching)
        .handle(wishlist::add)
        .handle(wishlist::remove)
        .handle(settings::slots)
        .handle(settings::limits)
        .handle(settings::rescan)
        .handle(settings::interest)
        .handle(settings::forget);
    let protected = pages
        .merge(actions)
        .merge(save)
        .merge(art_preview)
        .layer(axum::middleware::map_response(unstored))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            crate::auth::extract::require_session,
        ));
    Router::new()
        .merge(protected)
        .merge(crate::auth::routes::router(state.sessions.clone()))
        .route("/healthz", get(|| async { "ok" }))
        .datastar()
        .route("/assets/app.css", get(APP_CSS.serve()))
        .route("/assets/geist-mono.woff2", get(kit::font::serve))
        // Public like the other assets: a browser asks for the icon before anyone signs in.
        .route("/assets/icon-32.png", get(ICON_32.serve()))
        .route("/assets/icon-192.png", get(ICON_192.serve()))
        .route("/assets/apple-touch-icon.png", get(TOUCH_ICON.serve()))
        .layer(SecurityHeaders::new(&Csp::new().datastar()))
        .layer(axum::middleware::from_fn(compress_events))
        .layer(tower_http::compression::CompressionLayer::new())
        .with_state(state)
}

/// What is behind a session is not kept by the browser, which would show it
/// again on Back after signing out. A picture says for itself how long it is
/// good for.
async fn unstored(mut response: Response) -> Response {
    response
        .headers_mut()
        .entry(http::header::CACHE_CONTROL)
        .or_insert(http::HeaderValue::from_static("no-store"));
    response
}

/// Event streams compressed as they go: tower-http leaves them alone,
/// since its encoders hold output back until a block fills and a live
/// stream's updates would wait. Here brotli is flushed after every event,
/// so each reaches the browser at once, and the window it keeps across the
/// stream makes an update that mostly repeats the last one cheap: a search
/// redrawn each second, or the downloads list.
async fn compress_events(request: Request, next: Next) -> Response {
    use std::io::Write as _;
    let br = request
        .headers()
        .get(http::header::ACCEPT_ENCODING)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .any(|e| e.split(';').next().is_some_and(|e| e.trim() == "br"))
        });
    let response = next.run(request).await;
    let events = response
        .headers()
        .get(http::header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"text/event-stream"));
    if !br || !events {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    parts.headers.insert(
        http::header::CONTENT_ENCODING,
        http::HeaderValue::from_static("br"),
    );
    parts.headers.append(
        http::header::VARY,
        http::HeaderValue::from_static("accept-encoding"),
    );
    parts.headers.remove(http::header::CONTENT_LENGTH);
    let mut data = body.into_data_stream();
    let stream = async_stream::stream! {
        // Quality 5 and a 4 MiB window: cheap enough for every event.
        let mut encoder = brotli::CompressorWriter::new(Vec::new(), 4096, 5, 22);
        while let Some(chunk) = futures_util::StreamExt::next(&mut data).await {
            let Ok(chunk) = chunk else { break };
            if encoder.write_all(&chunk).and_then(|()| encoder.flush()).is_err() {
                break;
            }
            let out = std::mem::take(encoder.get_mut());
            if !out.is_empty() {
                yield Ok::<_, std::io::Error>(Bytes::from(out));
            }
        }
        yield Ok(Bytes::from(encoder.into_inner()));
    };
    Response::from_parts(parts, axum::body::Body::from_stream(stream))
}

static APP_CSS: Asset = Asset::new(
    include_bytes!("../assets/app.css"),
    "text/css; charset=utf-8",
);
static ICON_32: Asset = Asset::new(include_bytes!("../assets/icon-32.png"), "image/png");
static ICON_192: Asset = Asset::new(include_bytes!("../assets/icon-192.png"), "image/png");
static TOUCH_ICON: Asset = Asset::new(
    include_bytes!("../assets/apple-touch-icon.png"),
    "image/png",
);

/// A short hash of `bytes` (FNV-1a) for an address that changes with them.
fn fingerprint(bytes: &[u8]) -> String {
    let hash = bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// A view rendered as markup, which another template embeds as it is: everything in it was escaped as the view was
/// rendered. A view that fails to render (a `Display` impl erring) is logged and drawn as nothing.
trait Draw: Template + Sized {
    fn draw(&self) -> Html {
        Html::render(self).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not render a view");
            Html::new()
        })
    }

    /// The view as the kit's markup, for a slot of the kit's that takes it.
    fn markup(&self) -> koan_kit_web::Markup {
        koan_kit_web::Markup::render(self).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "could not render a view");
            koan_kit_web::Markup::default()
        })
    }
}

impl<T: Template> Draw for T {}

/// The regions in `html` sent as a patch, each morphed into the page by its id.
fn patch(html: &Html) -> Event {
    html.patch().into()
}

/// One patch as the whole answer.
fn one(html: Html) -> Response {
    askama_datastar::events([patch(&html)])
}

/// Elements added inside the one `selector` names, at its end or start.
fn insert(selector: &str, mode: ElementPatchMode, html: &Html) -> Event {
    html.patch().selector(selector).mode(mode).into()
}

/// A read that failed, as a page's answer: an open page is left as it is and
/// asks again.
struct Unread(anyhow::Error);

impl IntoResponse for Unread {
    fn into_response(self) -> Response {
        tracing::warn!(error = ?self.0, "could not read a page");
        let answer = (
            http::StatusCode::SERVICE_UNAVAILABLE,
            "This could not be read. Try again.",
        );
        answer.into_response()
    }
}

/// What a page shows, as it is read.
async fn read<T, E: Into<anyhow::Error>>(
    reading: impl Future<Output = Result<T, E>>,
) -> Result<T, Unread> {
    reading.await.map_err(|e| Unread(e.into()))
}

/// What an action answers in place of having been done: why it was not, or what
/// it asks first. The page it was sent from says why in the question the action
/// was asked by, or else as a flash.
struct Refused(Response);

impl Refused {
    fn because(words: impl std::fmt::Display) -> Self {
        let words = words.to_string();
        Self((http::StatusCode::UNPROCESSABLE_ENTITY, words).into_response())
    }
}

impl<E: Into<anyhow::Error>> From<E> for Refused {
    fn from(e: E) -> Self {
        Self::because(format_args!("{:#}", e.into()))
    }
}

impl IntoResponse for Refused {
    fn into_response(self) -> Response {
        self.0
    }
}

/// What was typed, trimmed, or a refusal in these `words` if that is nothing.
fn filled<'a>(typed: &'a str, words: &str) -> Result<&'a str, Refused> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Err(Refused::because(words));
    }
    Ok(typed)
}

/// A form body whose fields may repeat (checkboxes, several hidden paths),
/// which `axum::Form` does not collect.
fn fields(body: &[u8]) -> Vec<(String, String)> {
    url::form_urlencoded::parse(body).into_owned().collect()
}

fn field<'a>(fields: &'a [(String, String)], name: &str) -> Option<&'a str> {
    fields
        .iter()
        .find(|(k, _)| k == name)
        .map(|(_, v)| v.as_str())
        .filter(|v| !v.is_empty())
}

/// How long ago `t` was, in the reader's language and recomputed by the browser as time passes.
fn ago(t: chrono::DateTime<chrono::Utc>) -> kit::Time<'static> {
    kit::Time::millis(t.timestamp_millis()).relative()
}

fn percent(done: u64, total: u64) -> u64 {
    (done * 100).checked_div(total).unwrap_or(0).min(100)
}

/// A job's status as a person would say it.
fn status_label(status: &str) -> &'static str {
    match status {
        "review" => "needs a choice",
        "suspect" => "check quality",
        "importing" => "filing",
        "waiting" => "waiting",
        "downloading" => "downloading",
        "imported" => "in library",
        "failed" => "failed",
        "cancelled" => "cancelled",
        _ => "working",
    }
}

/// A state the server reports (a job's, a peer's, the session's) as a status in its tone.
fn state<'a>(state: &str, word: impl Into<kit::Text<'a>>) -> kit::Status<'a> {
    let tone = match state {
        "connected" | "online" | "keep" | "imported" => kit::Tone::Ok,
        "displaced" | "disconnected" | "rejected" | "failed" | "suspect" => kit::Tone::Bad,
        "spare" | "away" | "review" | "downloading" | "importing" | "waiting" => kit::Tone::Warn,
        "offline" | "cancelled" | "no-account" => kit::Tone::Neutral,
        _ => kit::Tone::Wait,
    };
    kit::Status::new(tone, word).busy(state == "connecting")
}

/// The last part of a peer's path.
fn leaf(name: &str) -> &str {
    name.rsplit(['\\', '/']).next().unwrap_or(name)
}

/// A peer's folder as a heading: its name and the one above, which is
/// usually the artist.
fn folder_heading(folder: &str) -> Option<String> {
    let parts: Vec<_> = folder
        .rsplit(['\\', '/'])
        .filter(|p| !p.is_empty())
        .take(2)
        .collect();
    match parts.as_slice() {
        [album, parent] => Some(format!("{parent} / {album}")),
        [album] => Some(album.to_string()),
        _ => None,
    }
}

/// A user's shares, from the top.
fn browse_href(username: &str) -> String {
    page::browse::Browse::at().username(username).to_string()
}

/// A user's profile; this account's own when `username` is empty.
fn profile_href(username: &str) -> String {
    page::profile::Profile::at().username(username).to_string()
}

/// A private conversation with a user.
fn message_href(username: &str) -> String {
    use page::chat::{Chat, Kind};
    Chat::with(Kind::Pm, username).to_string()
}

/// Rows shown at first, and added by each "Show more", in the lists that
/// grow without end: each kind of job, and upload history. A phone browser
/// cannot hold many thousands of them.
const PAGE: i64 = 100;

/// The most rows a page may ask for, whatever its signals say: fifty pages.
const MOST: i64 = 5_000;
