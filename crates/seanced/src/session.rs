//! The one Soulseek session this service runs, and where its credentials
//! come from.
//!
//! Soulseek allows one login per account and the listen port is one port, so
//! there is one engine. It starts from whichever credentials arrive first —
//! the environment at boot, the account last used, or the first request that
//! carries them — and switches when a request brings different ones.

use std::sync::Arc;

use anyhow::{Context, Result};
use slsk_engine::{Bans, Engine, EngineConfig, Profile, Status};
use tokio::sync::{Mutex, OnceCell};

use crate::config::Config;
use crate::crypto::Sealer;
use crate::db;
use crate::live::{self, Topic};

pub struct Session {
    engine: OnceCell<Engine>,
    start: Mutex<()>,
    /// Held while bans are read from the database and pushed into the
    /// engine, so an older read never lands after a newer one.
    bans: Mutex<()>,
    cfg: Arc<Config>,
    db: crate::db::Db,
    sealer: Sealer,
}

impl Session {
    pub fn new(cfg: Arc<Config>, db: crate::db::Db) -> Arc<Self> {
        Arc::new(Self {
            sealer: Sealer::new(&cfg.seal_key),
            engine: OnceCell::new(),
            start: Mutex::new(()),
            bans: Mutex::new(()),
            cfg,
            db,
        })
    }

    /// Push `account`'s bans as the database holds them, and the
    /// configured patterns, into the engine.
    pub async fn apply_bans(&self, engine: &Engine, account: &str) -> Result<()> {
        let _held = self.bans.lock().await;
        self.apply_bans_held(engine, account).await
    }

    async fn apply_bans_held(&self, engine: &Engine, account: &str) -> Result<()> {
        let names = db::bans(&self.db, account).await?;
        let patterns = self.ban_patterns(account).await?;
        // A set that will not build must not lift the deployment's patterns
        // or the bans by name with it.
        let bans = Bans::new(names.clone(), &patterns).unwrap_or_else(|e| {
            tracing::warn!(error = %e, "saved ban patterns could not be applied; using the configured ones");
            Bans::new(names.clone(), &self.cfg.ban_patterns).unwrap_or_else(|_| Bans::names(names))
        });
        engine.set_banned(bans);
        Ok(())
    }

    /// Save `pattern` for `account` and apply it, refused if the patterns
    /// would no longer build together. Checked and saved under one lock, so
    /// two patterns saved at once cannot each pass alone.
    pub async fn save_ban_pattern(
        &self,
        engine: &Engine,
        account: &str,
        pattern: &str,
    ) -> Result<()> {
        let _held = self.bans.lock().await;
        let mut patterns = self.ban_patterns(account).await?;
        patterns.push(pattern.to_string());
        Bans::new([], &patterns)
            .map_err(|e| anyhow::anyhow!("it cannot be used alongside the other patterns: {e}"))?;
        db::set_ban_pattern(&self.db, account, pattern, true).await?;
        self.apply_bans_held(engine, account).await
    }

    /// The configured patterns, then those saved for `account` that are
    /// still fit to ban by.
    pub async fn ban_patterns(&self, account: &str) -> Result<Vec<String>> {
        let mut patterns = self.cfg.ban_patterns.clone();
        for p in db::ban_patterns(&self.db, account).await? {
            match Bans::check_pattern(&p) {
                Ok(()) => patterns.push(p),
                Err(e) => tracing::warn!(pattern = %p, error = %e, "skipping a saved ban pattern"),
            }
        }
        Ok(patterns)
    }

    /// Patterns from the deployment's settings, which the web UI cannot
    /// remove.
    pub fn configured_ban_patterns(&self) -> &[String] {
        &self.cfg.ban_patterns
    }

    pub fn engine(&self) -> Option<&Engine> {
        self.engine.get()
    }

    pub fn require(&self) -> Result<&Engine> {
        self.engine().context("no Soulseek account is configured yet: sign in from the web UI or send credentials through the gateway")
    }

    /// Log in at boot if there is anything to log in with.
    pub async fn boot(self: &Arc<Self>) -> Result<()> {
        if let Some((u, p)) = self.cfg.account.clone() {
            self.use_account(&u, &p).await?;
        } else if let Some((u, sealed)) = db::active_account(&self.db).await? {
            match self.sealer.open(&sealed) {
                Ok(p) => {
                    self.use_account(&u, &p).await?;
                }
                Err(e) => {
                    tracing::warn!(error = %e, "stored credentials could not be unsealed; waiting for new ones")
                }
            }
        }
        Ok(())
    }

    /// Make `username`/`password` the account in use, starting the engine if
    /// it is not running and persisting the credentials if they changed.
    pub async fn use_account(self: &Arc<Self>, username: &str, password: &str) -> Result<Engine> {
        let _guard = self.start.lock().await;
        if let Some(engine) = self.engine.get() {
            if engine.username() != username || !engine.password_matches(password) {
                tracing::info!(%username, "switching Soulseek account");
                engine.set_credentials(username, password);
                db::save_account(&self.db, username, &self.sealer.seal(password)).await?;
            }
            return Ok(engine.clone());
        }
        let mut ec = EngineConfig::new(username, password);
        ec.server = self.cfg.server.clone();
        ec.listen_port = self.cfg.listen_port;
        ec.share_dirs = self.cfg.share_dirs.clone();
        ec.state_dir = self.cfg.state_dir.clone();
        ec.upload_slots = self.cfg.upload_slots;
        ec.upload_limit = self.cfg.upload_limit;
        ec.download_limit = self.cfg.download_limit;
        ec.searches_per_hour = self.cfg.searches_per_hour;
        ec.max_inbound_connections = self.cfg.max_inbound_connections;
        ec.max_inbound_per_address = self.cfg.max_inbound_per_address;
        ec.max_queued_bytes_per_user = self.cfg.max_queued_bytes_per_user;
        ec.max_queued_files_per_user = self.cfg.max_queued_files_per_user;
        ec.max_search_responders = self.cfg.max_search_responders;
        ec.max_search_results = self.cfg.max_search_results;
        ec.max_children = self.cfg.max_children;
        ec.accept_children = ec.max_children > 0;
        ec.description = self.cfg.description.clone();
        let engine = Engine::start(ec)
            .await
            .context("could not start the Soulseek engine")?;
        db::save_account(&self.db, username, &self.sealer.seal(password)).await?;
        self.engine.set(engine.clone()).ok();
        // The engine says nothing until it has read what is shared, which can take minutes.
        live::changed([Topic::Account]);
        tokio::spawn(apply_account_on_login(self.clone(), engine.clone()));
        Ok(engine)
    }
}

/// Bans and the profile live in the database per account; push them into
/// the engine every time a login lands, since the account may have changed.
/// Followed on the status watch rather than the event channel: a lagging
/// subscriber of that can miss a login, and banned users would then be
/// served.
async fn apply_account_on_login(session: Arc<Session>, engine: Engine) {
    let mut status = engine.status();
    loop {
        let logged_in = matches!(*status.borrow_and_update(), Status::LoggedIn { .. });
        if logged_in {
            let account = engine.username();
            if let Err(e) = session.apply_bans(&engine, &account).await {
                tracing::warn!(error = %e, "could not load bans");
            }
            match db::profile(&session.db, &account).await {
                Ok(saved) => engine.set_profile(match saved {
                    Some((description, picture)) => Profile {
                        description,
                        picture: picture.map(Into::into),
                    },
                    None => Profile {
                        description: session.cfg.description.clone(),
                        picture: None,
                    },
                }),
                Err(e) => tracing::warn!(error = %e, "could not load the profile"),
            }
            live::changed([Topic::Bans, Topic::Profile]);
        }
        // Until the next change of status: a login is seen however many
        // came and went while these were read.
        if status.changed().await.is_err() {
            return;
        }
    }
}
