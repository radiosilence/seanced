//! Profiles: the description and picture a user shows peers who ask, and
//! what the server says about them.
//!
//! Each peer answers for itself, so seeing someone's profile means
//! connecting to them, which takes a while or fails when they are offline;
//! the server's part (status, shares, speed, interests) arrives first and
//! stands on its own. The last few answers are kept, which is also what
//! their pictures are served from. This account's own profile is kept in
//! the database and set on the engine, which hands it to any peer asking.

use askamastar::{Address as _, Changes, Live, Page, Part as _, RouterExt as _, get, view};
use axum::Router;
use axum::extract::{DefaultBodyLimit, State};
use axum::response::Result;
use koan_kit_web as kit;

use super::__root::{Frame, Tab};
use crate::live::{self, Topic};
use crate::web::UiState;

mod _actions;
pub(in crate::web) mod _parts;
mod _reads;

use _actions::Save;
use _parts::Card;

/// The largest picture accepted for upload, before it is scaled down.
const MAX_UPLOAD: usize = 16 << 20;

pub(in crate::web) fn router() -> Router<UiState> {
    let save = Router::new()
        .handle(_actions::save)
        .layer(DefaultBodyLimit::max(MAX_UPLOAD));
    Router::new()
        .page::<Profile>()
        .handle(_actions::refresh)
        .handle(_reads::picture)
        .merge(save)
}

#[get("/profile")]
pub(in crate::web) struct Profile {
    /// This account's own when empty.
    username: String,
}

#[view("profile/page.html")]
pub(in crate::web) struct ProfileView {
    frame: Frame,
    username: String,
    card: Option<Live<Card>>,
    /// This account's description and whether it has a picture, for the
    /// form that edits them.
    edit: Option<(String, bool)>,
}

impl ProfileView {
    fn picture_input(&self) -> kit::Input<'static> {
        kit::Input::new(kit::InputKind::File, "picture").attr("accept", "image/jpeg,image/png")
    }
}

impl Page for Profile {
    type Cx = State<UiState>;
    type View = ProfileView;

    async fn load(&self, s: &State<UiState>) -> Result<ProfileView> {
        let username = self.username.trim().to_string();
        let frame = Frame::of(&s.app, Tab::Profile).await?;
        let mut view = ProfileView {
            frame: frame.heading((!username.is_empty()).then(|| username.clone())),
            username,
            card: None,
            edit: None,
        };
        let Some(engine) = s.app.session.engine() else {
            return Ok(view);
        };
        let me = engine.username();
        let user = if view.username.is_empty() {
            me.clone()
        } else {
            view.username.clone()
        };
        if user == me {
            let profile = engine.profile();
            view.edit = Some((profile.description, profile.picture.is_some()));
        }
        view.card = Some(Card::live(user, s).await?);
        Ok(view)
    }

    fn changes(&self, _: &State<UiState>) -> Changes {
        live::follow([Topic::Account, Topic::Profile])
    }
}
