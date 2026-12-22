use crate::{App, db};
use anyhow::Result;
/// A pattern banning every user whose name it matches, case ignored and
/// anywhere in the name unless anchored with `^` and `$`.
pub(crate) struct BanPattern {
    pub pattern: String,
    /// Set by the deployment (`BAN_PATTERNS`), so `unbanPattern` cannot
    /// remove it.
    pub configured: bool,
}
/// The deployment's patterns, then those saved for this account.
pub(crate) async fn ban_patterns(app: &App) -> anyhow::Result<Vec<BanPattern>> {
    let engine = app.session.require()?;
    let configured = app.session.configured_ban_patterns();
    let saved = db::ban_patterns(&app.db, &engine.username()).await?;
    Ok(configured
        .iter()
        .map(|p| BanPattern {
            pattern: p.clone(),
            configured: true,
        })
        .chain(saved.into_iter().map(|pattern| BanPattern {
            pattern,
            configured: false,
        }))
        .collect())
}

pub(crate) async fn set_ban_pattern(app: &App, pattern: &str, banned: bool) -> Result<bool> {
    let pattern = pattern.trim();
    if pattern.is_empty() {
        return Err(anyhow::Error::msg("the pattern is empty"));
    }
    let engine = app.session.require()?;
    let account = engine.username();
    if !banned {
        if !db::set_ban_pattern(&app.db, &account, pattern, false).await? {
            return Err(anyhow::Error::msg("no such pattern is saved"));
        }
        app.session.apply_bans(engine, &account).await?;
        // As in [`set_ban`], for this and for a pattern added.
        crate::live::changed(crate::live::Topic::Social);
        return Ok(true);
    }
    if app
        .session
        .configured_ban_patterns()
        .iter()
        .any(|p| p == pattern)
    {
        return Err(anyhow::Error::msg(
            "that pattern is already set by the deployment's BAN_PATTERNS",
        ));
    }
    slsk_engine::Bans::check_pattern(pattern).map_err(anyhow::Error::msg)?;
    app.session
        .save_ban_pattern(engine, &account, pattern)
        .await
        .map_err(|e| anyhow::Error::msg(format!("{e:#}")))?;
    crate::live::changed(crate::live::Topic::Social);
    Ok(true)
}

pub(crate) async fn set_ban(app: &App, username: &str, banned: bool) -> Result<bool> {
    let engine = app.session.require()?;
    let account = engine.username();
    db::set_ban(&app.db, &account, username, banned).await?;
    app.session.apply_bans(engine, &account).await?;
    // The write was announced before the ban took hold.
    crate::live::changed(crate::live::Topic::Social);
    Ok(true)
}
