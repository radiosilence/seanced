//! Written by `sdo` from the files in `routes/`. What is changed here is lost.

use ::askamastar::RouterExt as _;

#[path = "routes"]
pub mod __root {
    #[path = "__root.rs"]
    mod __file;
    pub use __file::*;

    #[path = "__root/-actions.rs"]
    pub mod _actions;

    #[path = "__root/-confirm.rs"]
    pub mod _confirm;

    #[path = "__root/-notices.rs"]
    pub mod _notices;

    #[path = "__root/-parts.rs"]
    pub mod _parts;
}

#[path = "routes"]
pub mod activity {
    #[path = "activity.rs"]
    mod __file;
    pub use __file::*;
}

#[path = "routes"]
pub mod bans {
    #[path = "bans.rs"]
    mod __file;
    pub use __file::*;
}

#[path = "routes"]
pub mod browse {
    #[path = "browse.rs"]
    mod __file;
    pub use __file::*;

    #[path = "browse/-actions.rs"]
    pub mod _actions;

    #[path = "browse/-place.rs"]
    pub mod _place;

    #[path = "browse/-tree.rs"]
    pub mod _tree;
}

#[path = "routes"]
pub mod buddies {
    #[path = "buddies.rs"]
    mod __file;
    pub use __file::*;
}

#[path = "routes"]
pub mod chat {
    #[path = "chat.rs"]
    mod __file;
    pub use __file::*;

    #[path = "chat/-actions.rs"]
    pub mod _actions;

    #[path = "chat/-parts.rs"]
    pub mod _parts;
}

#[path = "routes"]
pub mod index {
    #[path = "index.rs"]
    mod __file;
    pub use __file::*;
}

#[path = "routes"]
pub mod jobs {
    #[path = "jobs"]
    pub mod id {
        #[path = "$id.rs"]
        mod __file;
        pub use __file::*;

        #[path = "$id/-actions.rs"]
        pub mod _actions;

        #[path = "$id/-parts.rs"]
        mod __parts_rs;

        #[path = "$id"]
        pub mod _parts {
            pub use super::__parts_rs::*;

            #[path = "-parts/advice.rs"]
            pub mod advice;

            #[path = "-parts/arriving.rs"]
            pub mod arriving;
        }

        #[path = "$id/-reads.rs"]
        pub mod _reads;

        #[path = "$id/-sources.rs"]
        pub mod _sources;
    }
}

#[path = "routes"]
pub mod library {
    #[path = "library.rs"]
    mod __file;
    pub use __file::*;

    #[path = "library/-actions.rs"]
    mod __actions_rs;

    #[path = "library"]
    pub mod _actions {
        pub use super::__actions_rs::*;

        #[path = "-actions/apply.rs"]
        pub mod apply;

        #[path = "-actions/art.rs"]
        pub mod art;

        #[path = "-actions/edit.rs"]
        pub mod edit;

        #[path = "-actions/preview.rs"]
        pub mod preview;
    }

    #[path = "library/-acts.rs"]
    pub mod _acts;

    #[path = "library/-album.rs"]
    pub mod _album;

    #[path = "library/-parts.rs"]
    pub mod _parts;

    #[path = "library/-plan.rs"]
    pub mod _plan;

    #[path = "library/-reads.rs"]
    mod __reads_rs;

    #[path = "library"]
    pub mod _reads {
        pub use super::__reads_rs::*;

        #[path = "-reads/art.rs"]
        pub mod art;

        #[path = "-reads/edit.rs"]
        pub mod edit;

        #[path = "-reads/releases.rs"]
        pub mod releases;
    }

    #[path = "library/-typed.rs"]
    pub mod _typed;
}

#[path = "routes"]
pub mod peers {
    #[path = "peers.rs"]
    mod __file;
    pub use __file::*;
}

#[path = "routes"]
pub mod profile {
    #[path = "profile.rs"]
    mod __file;
    pub use __file::*;

    #[path = "profile/-actions.rs"]
    pub mod _actions;

    #[path = "profile/-parts.rs"]
    pub mod _parts;

    #[path = "profile/-reads.rs"]
    pub mod _reads;
}

#[path = "routes"]
pub mod search {
    #[path = "search.rs"]
    mod __file;
    pub use __file::*;

    #[path = "search/-actions.rs"]
    pub mod _actions;

    #[path = "search/-parts.rs"]
    pub mod _parts;
}

#[path = "routes"]
pub mod settings {
    #[path = "settings.rs"]
    mod __file;
    pub use __file::*;

    #[path = "settings/-push.rs"]
    pub mod _push;
}

#[path = "routes"]
pub mod triage {
    #[path = "triage.rs"]
    mod __file;
    pub use __file::*;
}

#[path = "routes"]
pub mod uploads {
    #[path = "uploads.rs"]
    mod __file;
    pub use __file::*;

    #[path = "uploads/-parts.rs"]
    pub mod _parts;
}

#[path = "routes"]
pub mod wishlist {
    #[path = "wishlist.rs"]
    mod __file;
    pub use __file::*;
}

#[rustfmt::skip]
pub fn router() -> ::axum::Router<__root::Context> {
    ::axum::Router::new()
        .page::<index::Downloads>()                           // GET  /
        .handle(__root::_actions::account)                    // POST /account
        .page::<activity::Activity>()                         // GET  /activity
        .page::<bans::Bans>()                                 // GET  /bans
        .handle(bans::ban)                                    // POST /bans/add
        .handle(bans::ban_matching)                           // POST /bans/patterns/add
        .handle(bans::unban_matching)                         // POST /bans/patterns/remove
        .handle(bans::unban)                                  // POST /bans/remove
        .page::<browse::Browse>()                             // GET  /browse
        .handle(browse::_actions::download_file)              // POST /browse/{username}/file/{key}
        .handle(browse::_actions::download_files)             // POST /browse/{username}/files
        .handle(browse::_actions::refresh)                    // POST /browse/{username}/refresh
        .handle(browse::_actions::download_tree)              // POST /browse/{username}/tree/{key}
        .handle(buddies::add_buddy)                           // POST /buddies
        .handle(buddies::set_buddy)                           // POST /buddies/{username}/{buddy}
        .page::<chat::Chat>()                                 // GET  /chat
        .handle(chat::_actions::join)                         // POST /chat/join
        .handle(chat::_actions::leave)                        // POST /chat/leave
        .handle(chat::_actions::say)                          // POST /chat/{kind}/{name}/say
        .handle(index::import_url)                            // POST /import-url
        .page::<jobs::id::Job>()                              // GET  /jobs/{id}
        .handle(jobs::id::_reads::compare)                    // GET  /jobs/{id}/compare/{release}
        .handle(jobs::id::_reads::files)                      // GET  /jobs/{id}/files
        .handle(jobs::id::_reads::pick)                       // GET  /jobs/{id}/pick
        .handle(jobs::id::_actions::pick_files)               // POST /jobs/{id}/pick
        .handle(jobs::id::_actions::use_release)              // POST /jobs/{id}/release
        .handle(jobs::id::_actions::resolve)                  // POST /jobs/{id}/resolve/{release}
        .handle(jobs::id::_reads::sources)                    // GET  /jobs/{id}/sources
        .handle(jobs::id::_reads::spectrogram)                // GET  /jobs/{id}/spectrogram/{n}
        .handle(jobs::id::_actions::act)                      // POST /jobs/{id}/{step}
        .page::<library::Library>()                           // GET  /library
        .handle(library::_reads::art::art_form)               // GET  /library/album/art
        .handle(library::_reads::art::cover)                  // GET  /library/album/cover
        .handle(library::_reads::edit::edit_form)             // GET  /library/album/edit
        .handle(library::_reads::releases::releases)          // GET  /library/album/releases
        .handle(library::_reads::releases::find_releases)     // GET  /library/album/releases/search
        .handle(library::_reads::art::pending_art)            // GET  /library/art/pending/{token}
        .handle(library::_reads::dismiss)                     // GET  /library/close/{slot}/{part}
        .handle(library::_reads::art::small_cover)            // GET  /library/cover/{album}
        .handle(__root::_notices::dismiss)                    // POST /notifications/{what}/{which}/dismiss
        .handle(peers::set_ban)                               // POST /peers/{username}/banned/{banned}
        .page::<profile::Profile>()                           // GET  /profile
        .handle(profile::_reads::picture)                     // GET  /profile/picture
        .handle(__root::_actions::reconnect)                  // POST /reconnect
        .page::<search::Search>()                             // GET  /search
        .handle(search::_actions::close_unpinned)             // POST /search/close-unpinned
        .handle(search::_actions::again)                      // POST /search/tabs/{id}/again
        .handle(search::_actions::close)                      // POST /search/tabs/{id}/close
        .handle(search::_actions::download)                   // POST /search/tabs/{id}/download/{folder}
        .handle(search::_actions::pin)                        // POST /search/tabs/{id}/pin
        .page::<settings::Settings>()                         // GET  /settings
        .handle(settings::interest)                           // POST /settings/interest
        .handle(settings::forget)                             // POST /settings/interest/{item}/forget
        .handle(settings::limits)                             // POST /settings/limits
        .handle(settings::_push::subscribe)                   // POST /settings/push
        .handle(settings::_push::kinds)                       // POST /settings/push/kinds
        .handle(settings::_push::unsubscribe)                 // POST /settings/push/off
        .handle(settings::_push::renew)                       // POST /settings/push/renew
        .handle(settings::_push::test)                        // POST /settings/push/test
        .handle(settings::_push::stop)                        // POST /settings/push/{id}/stop
        .handle(settings::rescan)                             // POST /settings/rescan
        .handle(settings::slots)                              // POST /settings/slots
        .page::<triage::Triage>()                             // GET  /triage
        .page::<uploads::Uploads>()                           // GET  /uploads
        .handle(uploads::cancel)                              // POST /uploads/cancel
        .page::<wishlist::Wishlist>()                         // GET  /wishlist
        .handle(wishlist::add)                                // POST /wishlist/add
        .handle(wishlist::remove)                             // POST /wishlist/{id}/remove
        .merge(library::_actions::layer(::axum::Router::new()
            .handle(library::_actions::apply::apply)          // POST /library/apply/{action}
            .handle(library::_actions::apply::convert)        // POST /library/convert
            .handle(library::_actions::apply::doubles)        // POST /library/doubles
            .handle(library::_actions::edit::batch_form)      // POST /library/edit
            .handle(library::_actions::apply::keep)           // POST /library/keep/{show}/{copies}/{album}
            .handle(library::_actions::preview::preview)      // POST /library/preview/{action}
            .handle(library::_actions::apply::clear)          // POST /library/run/{id}/clear
            .merge(library::_actions::art::layer(::axum::Router::new()
                .handle(library::_actions::art::art_preview)  // POST /library/art/preview
            ))
        ))
        .merge(profile::_actions::layer(::axum::Router::new()
            .handle(profile::_actions::save)                  // POST /profile
            .handle(profile::_actions::refresh)               // POST /profile/{username}/refresh
        ))
}
