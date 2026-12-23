//! The forms of a page as a browser reads them, so that a test sends what pressing something would.

use std::collections::{BTreeMap, HashMap};
use std::time::Duration;

use askama_datastar::escaping::send;
use axum::Router;
use axum::body::Body;
use axum::http::Request;

/// What pressing a button posts, and where.
pub(super) struct Press {
    pub to: String,
    pub fields: Vec<(String, String)>,
}

impl Press {
    pub fn request(&self) -> Request<Body> {
        let body = url::form_urlencoded::Serializer::new(String::new())
            .extend_pairs(&self.fields)
            .finish();
        Request::post(&self.to)
            .header("content-type", "application/x-www-form-urlencoded")
            .header("sec-fetch-site", "same-origin")
            .body(Body::from(body))
            .unwrap()
    }
}

#[derive(Default)]
struct Form {
    posts_to: Option<String>,
    fields: Vec<(String, String)>,
}

/// An attribute of a tag. Askama escapes `"` and `>` in every one.
fn says(tag: &str, name: &str) -> Option<String> {
    let (_, rest) = tag.split_once(&format!(" {name}=\""))?;
    let (value, _) = rest.split_once('"')?;
    Some(unescaped(value))
}

fn unescaped(text: &str) -> String {
    let text = text.replace("&#34;", "\"").replace("&#39;", "'");
    let text = text.replace("&#60;", "<").replace("&#62;", ">");
    text.replace("&#38;", "&")
}

/// What each button in `html` posts: the fields of its form as they are drawn and its own, or none where it asks for an
/// address by itself. One whose form is not there is left out, and so is what takes a file.
pub(super) fn presses(html: &str) -> Vec<Press> {
    let mut forms: HashMap<String, Form> = HashMap::new();
    let mut buttons = Vec::new();
    let mut around = None;
    for (at, tag) in html.split('<').enumerate().skip(1) {
        let (tag, text) = tag.split_once('>').unwrap_or((tag, ""));
        let kind = tag.split_whitespace().next().unwrap_or_default();
        let of = says(tag, "form").or_else(|| around.clone());
        let mut add = |value: String| {
            if let (Some(of), Some(name)) = (&of, says(tag, "name")) {
                let form = forms.entry(of.clone()).or_default();
                form.fields.push((name, value));
            }
        };
        match kind {
            "form" => {
                let id = says(tag, "id").unwrap_or_else(|| at.to_string());
                let is_read = says(tag, "method").as_deref() == Some("post")
                    && says(tag, "enctype").is_none();
                let form = forms.entry(id.clone()).or_default();
                form.posts_to = says(tag, "action").filter(|_| is_read);
                around = Some(id);
            }
            "/form" => around = None,
            "textarea" => add(unescaped(text)),
            // The first of its options stands for the one chosen.
            "select" => add(String::new()),
            "input" => {
                let is_box = ["checkbox", "radio"].map(Some);
                let is_box = is_box.contains(&says(tag, "type").as_deref());
                if !is_box || tag.contains(" checked") {
                    add(says(tag, "value").unwrap_or_default());
                }
            }
            "button" => {
                let own = says(tag, "name").zip(says(tag, "value"));
                if let Some((_, how)) = tag.split_once("@post(el.dataset.url") {
                    let of = of.filter(|_| how.contains("contentType"));
                    buttons.push((of, says(tag, "data-url"), own));
                } else if says(tag, "type").as_deref() != Some("button") {
                    buttons.push((of, says(tag, "formaction"), own));
                }
            }
            _ => {}
        }
    }
    let press = |(of, to, own): (Option<String>, Option<String>, _)| {
        let form = match of {
            Some(of) => forms.get(&of)?,
            None => &Form::default(),
        };
        Some(Press {
            to: to.or_else(|| form.posts_to.clone())?,
            fields: form.fields.iter().cloned().chain(own).collect(),
        })
    };
    buttons.into_iter().filter_map(press).collect()
}

/// Presses each button on those pages once, all at the same time, and says which sent less than its action takes.
pub(super) async fn lacking(router: &Router, pages: &[String]) -> Vec<String> {
    let mut each = BTreeMap::new();
    for press in pages.iter().flat_map(|page| presses(page)) {
        // A preview takes whatever comes, and some ask MusicBrainz.
        if !press.to.starts_with("/library/preview/") {
            let mut names: Vec<_> = press.fields.iter().map(|(name, _)| name.clone()).collect();
            names.dedup();
            each.insert((press.to.clone(), names), press);
        }
    }
    assert!(each.len() > 20, "only {} to press", each.len());
    let pressed = each.values().map(async |press| {
        let (_, said) = send(router, press.request(), Duration::from_secs(2)).await;
        said.contains("missing field")
            .then(|| format!("{}: {said}", press.to))
    });
    let said = futures_util::future::join_all(pressed).await;
    said.into_iter().flatten().collect()
}
