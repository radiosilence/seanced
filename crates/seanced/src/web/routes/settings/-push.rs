//! Which notifications this browser is sent. `push.js` subscribes it, which only the browser can do.

use anyhow::Context as _;
use askamastar::{Address as _, Said, post, said};
use axum::http::{HeaderMap, header};
use axum::response::Redirect;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use super::Settings;
use crate::db;
use crate::jobs::check_url;
use crate::web::state::notices::push::Sent;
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
    headers: HeaderMap,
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
    if !check_url(&endpoint).is_ok_and(|url| url.scheme() == "https") {
        return Err(Refused::because("That is not where a browser is reached."));
    }
    let (p256dh, auth) = (key(&p256dh)?, key(&auth)?);
    let agent = headers.get(header::USER_AGENT);
    let name = named(
        agent
            .and_then(|agent| agent.to_str().ok())
            .unwrap_or_default(),
    );
    let notices = &s.notices;
    notices
        .subscribe(&s.browser, name, endpoint, p256dh, auth)
        .await?;
    Ok(Settings::at().redirect())
}

/// A browser by its `User-Agent`, as its owner would know it: "Safari on iPhone". The first of each that is in it, since
/// most say they are several.
fn named(agent: &str) -> String {
    const BROWSERS: &[(&str, &str)] = &[
        ("Edg", "Edge"),
        ("OPR", "Opera"),
        ("Firefox", "Firefox"),
        ("FxiOS", "Firefox"),
        ("CriOS", "Chrome"),
        ("Chrome", "Chrome"),
        ("Safari", "Safari"),
    ];
    const SYSTEMS: &[(&str, &str)] = &[
        ("iPhone", "iPhone"),
        ("iPad", "iPad"),
        ("Android", "Android"),
        ("Windows", "Windows"),
        ("Macintosh", "Mac"),
        ("Linux", "Linux"),
    ];
    let first = |of: &[(&str, &'static str)], or| {
        let found = of.iter().find(|(says, _)| agent.contains(says));
        found.map_or(or, |(_, name)| *name)
    };
    // One on the Home Screen of an iPhone names no browser.
    let browser = first(BROWSERS, "A browser");
    format!("{browser} on {}", first(SYSTEMS, "another system"))
}

/// Tells of the sign-in a browser has now, which does not last as long as its subscription. One that was ended stays so.
#[post("/settings/push/renew")]
pub struct Renew {
    endpoint: String,
}

pub async fn renew(s: Visitor, Renew { endpoint }: Renew) -> Result<Redirect, Refused> {
    db::renew_push(&s.app.db, endpoint, s.browser.0.to_vec()).await?;
    Ok(Settings::at().redirect())
}

/// Ends the subscription of any browser, as one that was lost or lent.
#[post("/settings/push/{id}/stop")]
pub struct Stop {
    id: i64,
}

pub async fn stop(s: Visitor, Stop { id }: Stop) -> Result<Redirect, Refused> {
    db::drop_push_by_id(&s.app.db, id).await?;
    Ok(Settings::at().redirect())
}

#[post("/settings/push/off")]
pub struct Unsubscribe;

pub async fn unsubscribe(s: Visitor, _: Unsubscribe) -> Result<Redirect, Refused> {
    db::drop_push_of(&s.app.db, s.browser.0.to_vec()).await?;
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
    match s.notices.send(&to, &notice).await? {
        Sent::Taken => Ok((said("Sent"), Settings::at().redirect())),
        Sent::Gone => Err(Refused::because(
            "This browser no longer takes them. Turn them on again.",
        )),
        Sent::Later(why) => Err(Refused::because(format_args!(
            "Its vendor did not take it: {why}"
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_browser_is_named_as_its_owner_knows_it() {
        for (agent, name) in [
            (
                "Mozilla/5.0 (iPhone; CPU iPhone OS 18_5 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/18.5 Mobile/15E148 Safari/604.1",
                "Safari on iPhone",
            ),
            (
                "Mozilla/5.0 (Linux; Android 10; K) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/139.0.0.0 Mobile Safari/537.36",
                "Chrome on Android",
            ),
            (
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/139.0.0.0 Safari/537.36 Edg/139.0.0.0",
                "Edge on Windows",
            ),
            (
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10.15; rv:142.0) Gecko/20100101 Firefox/142.0",
                "Firefox on Mac",
            ),
            ("", "A browser on another system"),
        ] {
            assert_eq!(named(agent), name);
        }
    }
}
