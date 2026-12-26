use koan_kit_web as kit;

mod browse;
#[cfg(unix)]
mod cost;
mod drawn;
mod escaping;
mod fixture;
mod library;
#[cfg(unix)]
mod notices;
mod profile;
mod typed;

/// Datastar's `data-show` acts only once Datastar has loaded, so an element
/// that starts hidden flashes until then; such elements carry `hidden` and
/// `data-attr:hidden`. Nothing else may use the name either, since Datastar
/// would run its value as script.
#[test]
fn nothing_waits_for_datastar_to_be_hidden() {
    let attr = concat!("data-", "show");
    let mut files = Vec::new();
    let mut dirs = vec![std::path::PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/templates"
    ))];
    dirs.push(concat!(env!("CARGO_MANIFEST_DIR"), "/src").into());
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                files.push(path);
            }
        }
    }
    for path in files {
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            !text.contains(&format!("{attr}=")) && !text.contains(&format!("{attr}:")),
            "{} uses {attr}",
            path.display()
        );
    }
}

/// The committed stylesheet asks for the font beside it by the hash of the
/// one koan-kit-web serves there, so a kit bump without `mise run web:css` fails.
#[test]
fn the_stylesheet_names_the_font_the_kit_serves() {
    assert!(include_str!("../../assets/app.css").contains(&kit::font::url("app.css")));
}

/// A fragment drawn twice from the same state is the same markup, so a stream does not send it again.
#[test]
fn a_redraw_from_the_same_state_compares_equal() {
    let draw = |url: &'static str| {
        kit::Button::bordered("Retry")
            .busy_key("job")
            .post(url)
            .to_string()
    };
    assert_eq!(draw("/jobs/1/retry"), draw("/jobs/1/retry"));
    assert_ne!(draw("/jobs/1/retry"), draw("/jobs/2/retry"));
}
