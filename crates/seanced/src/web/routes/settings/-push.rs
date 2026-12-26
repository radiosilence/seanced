//! Which notifications this browser is sent. `push.js` subscribes it, which only the browser can do.

use anyhow::Context as _;
use askamastar::{Address as _, Said, post, said};
use axum::response::Redirect;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use url::Url;

use super::Settings;
use crate::db;
use crate::live::{self, Topic};
use crate::web::state::notices::{Kind, Notice};
use crate::web::{Refused, Visitor};

/// Where this browser's vendor takes what is sent to it, and the keys to encrypt that with, as the browser gives them.
#[post("/settings/push")]
pub struct Subscribe {
    endpoint: String,
    p256dh: String,
    auth: String,
}

pub async fn subscribe(
    s: Visitor,
    Subscribe {
        endpoint,
        p256dh,
        auth,
    }: Subscribe,
) -> Result<Redirect, Refused> {
    let key = |b64: &str| {
        let b64 = b64.trim_end_matches('=');
        URL_SAFE_NO_PAD.decode(b64).context("not a browser's key")
    };
    if !Url::parse(&endpoint).is_ok_and(|url| url.scheme() == "https") {
        return Err(Refused::because("That is not where a browser is reached."));
    }
    let (p256dh, auth) = (key(&p256dh)?, key(&auth)?);
    let notices = &s.notices;
    notices
        .subscribe(&s.browser, endpoint, p256dh, auth)
        .await?;
    Ok(Settings::at().redirect())
}

#[post("/settings/push/off")]
pub struct Unsubscribe;

pub async fn unsubscribe(s: Visitor, _: Unsubscribe) -> Result<Redirect, Refused> {
    db::drop_push_of(&s.app.db, s.browser.0.to_vec()).await?;
    live::changed([Topic::Push]);
    Ok(Settings::at().redirect())
}

/// The kinds it is sent, by name.
#[post("/settings/push/kinds")]
pub struct Kinds {
    kind: Vec<String>,
}

pub async fn kinds(s: Visitor, Kinds { kind }: Kinds) -> Result<Redirect, Refused> {
    let without = Kind::ALL.iter().map(|k| k.name().to_string());
    let without = without.filter(|name| !kind.contains(name)).collect();
    db::set_push_without(&s.app.db, s.browser.0.to_vec(), without).await?;
    live::changed([Topic::Push]);
    Ok(Settings::at().redirect())
}

#[post("/settings/push/test")]
pub struct Test;

/// Sent though a page is in view, since it was asked for on one.
pub async fn test(s: Visitor, _: Test) -> Result<(Said, Redirect), Refused> {
    let to = db::push_to(&s.app.db, s.browser.0.to_vec()).await?;
    let to = to.ok_or_else(|| Refused::because("This browser is not sent notifications."))?;
    let notice = Notice {
        kind: Kind::Message,
        key: "test".into(),
        about: "test".into(),
        title: "séanced".into(),
        detail: "Notifications reach this browser.".into(),
        href: Settings::at().to_string(),
        at: None,
        listed: None,
    };
    s.notices.send(&to, &notice).await?;
    Ok((said("Sent"), Settings::at().redirect()))
}
