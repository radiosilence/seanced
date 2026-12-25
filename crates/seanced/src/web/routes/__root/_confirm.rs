//! What a large download asks first, on whichever page it was asked for.

use askama::Template;
use askamastar::Action;
use koan_kit_web as kit;

use crate::web::{Draw, Refused};

#[derive(Template)]
#[template(path = "__root/confirm.html")]
struct DownloadConfirm<'a> {
    action: &'a Action,
    fields: Vec<(&'static str, String)>,
    count: usize,
    size: String,
    confirmation: String,
}

/// Ask about the files the handler will queue, including artwork and nested
/// albums, in place of doing `action` with `fields`. What is agreed to is the
/// total: a listing asked for again can change it between the two requests.
pub(in crate::web) fn confirm_download(
    action: &Action,
    fields: Vec<(&'static str, String)>,
    confirmed: Option<String>,
    sizes: impl Iterator<Item = u64>,
) -> Result<(), Refused> {
    let (count, bytes) = sizes.fold((0usize, 0u128), |(n, sum), size| {
        (n + 1, sum + u128::from(size))
    });
    if count <= 50 {
        return Ok(());
    }
    let confirmation = format!("{count}-{bytes}");
    if confirmed.as_ref() == Some(&confirmation) {
        return Ok(());
    }
    let size = if bytes < 10_000_000 {
        "<0.01".to_owned()
    } else {
        format!("{:.2}", bytes as f64 / 1e9)
    };
    let sheet = DownloadConfirm {
        action,
        fields,
        count,
        size,
        confirmation,
    }
    .draw();
    Err(Refused(askama_datastar::events([crate::web::insert(
        "#download-confirm",
        askama_datastar::ElementPatchMode::Replace,
        &sheet,
    )])))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web::routes::browse::_actions::DownloadFiles;

    #[test]
    fn large_downloads_require_confirmation_of_the_current_total() {
        let ask = |count, confirmed: Option<&str>| {
            let sizes = std::iter::repeat_n(20_000_000, count);
            let action = DownloadFiles::at("peer");
            confirm_download(&action, Vec::new(), confirmed.map(str::to_string), sizes).is_err()
        };
        assert!(!ask(50, None));
        assert!(ask(51, None));
        assert!(!ask(51, Some("51-1020000000")));
        assert!(ask(52, Some("51-1020000000")));
    }

    #[test]
    fn confirmation_keeps_repeated_fields_and_escapes_the_peer() {
        let sheet = DownloadConfirm {
            action: &DownloadFiles::at("<peer>"),
            fields: vec![("f", "<one>".into()), ("f", "two".into())],
            count: 51,
            size: "1.02".into(),
            confirmation: "51-1020000000".into(),
        }
        .render()
        .unwrap();
        assert!(sheet.contains("1.02 GB"));
        assert!(sheet.contains(&askama_datastar::escaping::escaped("<one>")));
        assert!(!sheet.contains("<peer>"));
        assert_eq!(sheet.matches("name=\"f\"").count(), 2);
    }
}
