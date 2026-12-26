//! Server-side sessions and login flows, keyed by opaque ids.
//!
//! Cookies carry an id and nothing else — no JWT, nothing forgeable, nothing
//! claim-bearing on the client. Sessions are rows in SQLite, keyed by the
//! id's SHA-256, so a deploy signs no one out and the table alone signs no one
//! in. A login flow lasts minutes and is used once, so it stays in memory: a
//! restart mid-login costs one retry.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use parking_lot::Mutex;
use rand::Rng as _;
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use sha2::{Digest, Sha256};

use crate::db::ts;

/// A signed-in session that has not expired.
pub(crate) const SESSION: &str =
    "SELECT sub FROM ui_sessions WHERE id_hash = ?1 AND expires_at > ?2";

#[derive(Clone, Debug)]
pub struct Session {
    /// Hydra's subject. Not shown anywhere; it is what makes a session an
    /// identity rather than a bare permit.
    pub sub: String,
    /// The hash of its id, which tells one browser from another.
    pub id_hash: Arc<[u8]>,
}

/// A login round-trip in progress: the PKCE verifier and the CSRF state, held
/// server-side so neither travels through the browser.
#[derive(Clone, Debug)]
pub struct Flow {
    pub verifier: String,
    pub csrf: String,
    pub expires: Instant,
}

#[derive(Clone)]
pub struct Sessions {
    db: crate::db::Db,
    flows: Arc<Mutex<HashMap<String, Flow>>>,
}

fn hash(id: &str) -> Vec<u8> {
    Sha256::digest(id.as_bytes()).to_vec()
}

impl Sessions {
    pub fn new(db: crate::db::Db) -> Self {
        Self {
            db,
            flows: Arc::default(),
        }
    }

    /// A URL-safe opaque id with 128 bits behind it.
    pub fn token() -> String {
        let mut bytes = [0u8; 16];
        rand::rng().fill_bytes(&mut bytes);
        URL_SAFE_NO_PAD.encode(bytes)
    }

    pub async fn create(&self, sub: &str, ttl: Duration) -> crate::db::Result<String> {
        let id = Self::token();
        let id_hash = hash(&id);
        let sub = sub.to_string();
        // Expired rows go on each sign-in; there are too few to need a sweeper.
        let now = chrono::Utc::now();
        self.db
            .run(move |c| {
                c.execute("DELETE FROM ui_sessions WHERE expires_at < ?1", [ts(&now)])?;
                c.execute(
                    "INSERT INTO ui_sessions (id_hash, sub, expires_at) \
                     VALUES (?1, ?2, ?3)",
                    params![id_hash, sub, ts(&(now + ttl))],
                )
            })
            .await?;
        Ok(id)
    }

    /// `None` for an unknown or expired id, and when the database cannot be
    /// asked: a sign-in page is the safe answer to not knowing.
    pub async fn get(&self, id: &str) -> Option<Session> {
        let id_hash = hash(id);
        let known_by = id_hash.clone().into();
        self.db
            .run(move |c| {
                c.prepare_cached(SESSION)?
                    .query_row(params![id_hash, ts(&chrono::Utc::now())], |r| {
                        r.get::<_, String>(0)
                    })
                    .optional()
            })
            .await
            .inspect_err(|e| tracing::warn!(error = %e, "session lookup failed"))
            .ok()
            .flatten()
            .map(|sub| Session {
                sub,
                id_hash: known_by,
            })
    }

    /// Signs a browser out, which is sent no more notifications.
    pub async fn delete(&self, id: &str) -> crate::db::Result<()> {
        let id_hash = hash(id);
        self.db
            .run(move |c| {
                let tx = c.transaction_with_behavior(TransactionBehavior::Immediate)?;
                for sql in [
                    "DELETE FROM push_subscriptions WHERE browser = ?1",
                    "DELETE FROM ui_sessions WHERE id_hash = ?1",
                ] {
                    tx.execute(sql, [&id_hash])?;
                }
                tx.commit()
            })
            .await
    }

    pub fn begin_flow(&self, verifier: &str, csrf: &str, ttl: Duration) -> String {
        let id = Self::token();
        let flow = Flow {
            verifier: verifier.to_string(),
            csrf: csrf.to_string(),
            expires: Instant::now() + ttl,
        };
        // Anyone can start a login, and most never finish one: expired flows
        // go, and past a cap the oldest make room.
        const MAX_FLOWS: usize = 1024;
        let mut flows = self.flows.lock();
        let now = Instant::now();
        flows.retain(|_, f| f.expires > now);
        while flows.len() >= MAX_FLOWS {
            let Some(oldest) = flows
                .iter()
                .min_by_key(|(_, f)| f.expires)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            flows.remove(&oldest);
        }
        flows.insert(id.clone(), flow);
        id
    }

    /// One-shot: taking a flow consumes it, so a callback cannot be replayed.
    pub fn take_flow(&self, id: &str) -> Option<Flow> {
        let flow = self.flows.lock().remove(id)?;
        (Instant::now() < flow.expires).then_some(flow)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn sessions() -> Sessions {
        Sessions::new(crate::db::Db::memory().await)
    }

    #[tokio::test]
    async fn take_flow_returns_once_then_none() {
        let sessions = sessions().await;
        let id = sessions.begin_flow("verifier", "csrf", Duration::from_secs(60));
        assert!(sessions.take_flow(&id).is_some());
        assert!(sessions.take_flow(&id).is_none());
    }

    #[test]
    fn two_tokens_differ() {
        assert_ne!(Sessions::token(), Sessions::token());
    }

    #[tokio::test]
    async fn a_created_session_is_found_and_a_deleted_one_is_not() {
        let sessions = sessions().await;
        let id = sessions
            .create("someone", Duration::from_secs(60))
            .await
            .unwrap();
        assert_eq!(sessions.get(&id).await.unwrap().sub, "someone");
        assert!(sessions.get("not-a-session").await.is_none());
        sessions.delete(&id).await.unwrap();
        assert!(sessions.get(&id).await.is_none());
    }

    /// Or it would be sent notifications with nobody left to sign it out.
    #[tokio::test]
    async fn a_browser_still_sent_notifications_is_still_signed_in() {
        let sessions = sessions().await;
        let id = sessions.create("someone", Duration::from_secs(60)).await;
        let (id, db) = (id.unwrap(), &sessions.db);
        let browser = hash(&id);
        db.run(move |c| {
            c.execute(
                "INSERT INTO push_subscriptions (endpoint, name, browser, p256dh, auth, without) \
                 VALUES ('https://push.example', '', ?1, '', '', '[]')",
                [browser],
            )?;
            c.execute_batch(
                "CREATE TRIGGER full BEFORE DELETE ON push_subscriptions \
                 BEGIN SELECT RAISE(ABORT, 'the disk is full'); END",
            )
        })
        .await
        .unwrap();
        assert!(sessions.delete(&id).await.is_err());
        assert!(sessions.get(&id).await.is_some());
    }

    #[tokio::test]
    async fn an_expired_session_is_not_found() {
        let sessions = sessions().await;
        let id = sessions.create("someone", Duration::ZERO).await.unwrap();
        assert!(sessions.get(&id).await.is_none());
    }

    #[tokio::test]
    async fn an_expired_flow_is_not_taken() {
        let sessions = sessions().await;
        let id = sessions.begin_flow("verifier", "csrf", Duration::ZERO);
        assert!(sessions.take_flow(&id).is_none());
    }
}
