//! What waits for somebody, in the drawer that the bell opens, and what has just happened, as toasts. Both are read from
//! memory, where [`crate::web::state::notices`] keeps them.

use askamastar::{Back, Changes, Part, post, view};
use axum::extract::State;
use axum::response::Result;
use koan_kit_web as kit;

use crate::live::{self, Topic};
use crate::web::state::notices::looking::Browser;
use crate::web::state::notices::{Kind, Listed, Notice, Notices};
use crate::web::{Refused, UiState};

/// The drawer's id.
pub const WAITING: &str = "notifications";

/// How many wait, on what opens the drawer.
#[view("__root/bell.html")]
pub struct Bell {
    waiting: usize,
}

impl Part for Bell {
    type Key = ();
    type Cx = Notices;

    fn key(&self) {}

    async fn load((): (), notices: &Notices) -> Result<Self> {
        Ok(Self {
            waiting: notices.waiting().len(),
        })
    }

    fn changes((): (), _: &Notices) -> Changes {
        live::follow([Topic::Notices])
    }
}

impl Bell {
    fn count(&self) -> String {
        match self.waiting {
            0 => String::new(),
            n => n.to_string(),
        }
    }
}

/// What waits, newest first.
#[view("__root/waiting.html")]
pub struct Waiting {
    notices: Vec<Notice>,
}

impl Part for Waiting {
    type Key = ();
    type Cx = Notices;

    fn key(&self) {}

    async fn load((): (), notices: &Notices) -> Result<Self> {
        Ok(Self {
            notices: notices.waiting(),
        })
    }

    fn changes((): (), _: &Notices) -> Changes {
        live::follow([Topic::Notices])
    }
}

impl Waiting {
    fn ago(&self, at: &chrono::DateTime<chrono::Utc>) -> kit::Time<'static> {
        crate::web::ago(*at)
    }
    fn take_off(&self, (what, which): &(Listed, String)) -> kit::Button<'static> {
        let label = match what {
            Listed::Messages => "Mark read",
            Listed::Job | Listed::Wish => "Dismiss",
        };
        kit::Button::quiet(label).post(Dismiss::at(*what, which))
    }
}

/// What this browser has just been told. While a page has it, the browser is taken to be looking.
#[view("__root/news.html")]
pub struct News {
    browser: Browser,
    news: Vec<Notice>,
}

impl Part for News {
    type Key = Browser;
    type Cx = Notices;

    fn key(&self) -> Browser {
        self.browser.clone()
    }

    async fn load(browser: Browser, notices: &Notices) -> Result<Self> {
        Ok(Self {
            news: notices.news_for(&browser),
            browser,
        })
    }

    fn changes(browser: Browser, notices: &Notices) -> Changes {
        live::follow([Topic::News]).or(notices.looking().hold(browser))
    }
}

impl News {
    fn toast<'a>(&self, notice: &'a Notice) -> kit::Toast<'a> {
        let toast = kit::Toast::new(&*notice.key, &*notice.title)
            .detail(&*notice.detail)
            .href(&*notice.href)
            .dismiss("Dismiss");
        match notice.kind {
            Kind::Failed | Kind::Account => toast.tone(kit::Tone::Bad),
            Kind::Choice | Kind::Check => toast.tone(kit::Tone::Warn),
            Kind::Message | Kind::Wish | Kind::Filed | Kind::Mention => toast,
        }
    }
}

/// Takes something off the list that was not dealt with.
#[post("/notifications/{what}/{which}/dismiss")]
pub struct Dismiss {
    what: Listed,
    which: String,
}

pub async fn dismiss(
    State(s): State<UiState>,
    back: Back,
    Dismiss { what, which }: Dismiss,
) -> Result<Back, Refused> {
    s.notices.dismiss(what, &which).await?;
    Ok(back)
}
