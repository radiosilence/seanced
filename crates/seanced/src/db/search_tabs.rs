//! The searches kept as tabs, and what each found.

use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use super::{Db, Json, Result, ts, ts_from};

/// A search open as a tab on the Search page.
#[derive(Debug, Clone)]
pub struct SearchTab {
    pub id: Uuid,
    pub query: String,
    pub lossless: bool,
    pub pinned: bool,
    /// When it finished; none while it runs.
    pub searched_at: Option<chrono::DateTime<chrono::Utc>>,
    pub responses: i64,
    /// Folders it found, of which the best are kept.
    pub found: i64,
    pub error: Option<String>,
}

impl SearchTab {
    fn from_row(r: &rusqlite::Row<'_>) -> Result<Self> {
        Ok(Self {
            id: r.get("id")?,
            query: r.get("query")?,
            lossless: r.get("lossless")?,
            pinned: r.get("pinned")?,
            searched_at: r
                .get::<_, Option<String>>("searched_at")?
                .map(|t| ts_from(&t))
                .transpose()?,
            responses: r.get("responses")?,
            found: r.get("found")?,
            error: r.get("error")?,
        })
    }
}

const SEARCH_TAB: &str =
    "SELECT id, query, lossless, pinned, searched_at, responses, found, error FROM search_tabs";

/// Unpinned tabs kept; opening another closes the oldest past this.
const UNPINNED_TABS: i64 = 100;

/// Pinned first, then in the order they were opened.
pub async fn search_tabs(db: &Db) -> Result<Vec<SearchTab>> {
    db.run(|c| {
        c.prepare_cached(&format!("{SEARCH_TAB} ORDER BY pinned DESC, opened_at"))?
            .query_map([], SearchTab::from_row)?
            .collect()
    })
    .await
}

pub async fn search_tab(db: &Db, id: Uuid) -> Result<Option<SearchTab>> {
    db.run(move |c| {
        c.prepare_cached(&format!("{SEARCH_TAB} WHERE id = ?1"))?
            .query_row(params![id], SearchTab::from_row)
            .optional()
    })
    .await
}

/// The tab already open for these words and filter.
pub async fn find_search_tab(db: &Db, query: &str, lossless: bool) -> Result<Option<SearchTab>> {
    let query = query.to_string();
    db.run(move |c| {
        c.prepare_cached(&format!(
            "{SEARCH_TAB} WHERE lower(query) = lower(?1) AND lossless = ?2 ORDER BY opened_at LIMIT 1"
        ))?
        .query_row(params![query, lossless], SearchTab::from_row)
        .optional()
    })
    .await
}

/// A new tab, running; the oldest unpinned tabs past the limit are closed.
pub async fn open_search_tab(db: &Db, query: &str, lossless: bool) -> Result<Uuid> {
    let query = query.to_string();
    let id = Uuid::new_v4();
    db.run(move |c| {
        c.execute(
            "INSERT INTO search_tabs (id, query, lossless, opened_at) VALUES (?1, ?2, ?3, ?4)",
            params![id, query, lossless, ts(&chrono::Utc::now())],
        )?;
        c.execute(
            "DELETE FROM search_tabs WHERE id IN (SELECT id FROM search_tabs WHERE NOT pinned \
             ORDER BY opened_at DESC LIMIT -1 OFFSET ?1)",
            params![UNPINNED_TABS],
        )?;
        Ok(id)
    })
    .await
}

/// The best folders a finished tab kept.
pub async fn search_tab_folders(db: &Db, id: Uuid) -> Result<Vec<crate::folders::Folder>> {
    db.run(move |c| {
        let folders: Option<Json<Vec<crate::folders::Folder>>> = c
            .query_row(
                "SELECT folders FROM search_tabs WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(folders.map(|f| f.0).unwrap_or_default())
    })
    .await
}

/// Forget what the tab found, as it searches again.
pub async fn rerun_search_tab(db: &Db, id: Uuid) -> Result<()> {
    db.run(move |c| {
        c.execute(
            "UPDATE search_tabs SET searched_at = NULL, responses = 0, found = 0, folders = NULL, \
             error = NULL WHERE id = ?1",
            params![id],
        )?;
        Ok(())
    })
    .await
}

/// What the tab's search found, or why it could not run.
pub async fn finish_search_tab(
    db: &Db,
    id: Uuid,
    responses: usize,
    found: usize,
    folders: Vec<crate::folders::Folder>,
    error: Option<String>,
) -> Result<()> {
    let now = ts(&chrono::Utc::now());
    db.run(move |c| {
        c.execute(
            "UPDATE search_tabs SET searched_at = ?2, responses = ?3, found = ?4, folders = ?5, \
             error = ?6 WHERE id = ?1",
            params![
                id,
                now,
                responses as i64,
                found as i64,
                Json(folders),
                error
            ],
        )?;
        Ok(())
    })
    .await
}

pub async fn pin_search_tab(db: &Db, id: Uuid, pinned: bool) -> Result<()> {
    db.run(move |c| {
        c.execute(
            "UPDATE search_tabs SET pinned = ?2 WHERE id = ?1",
            params![id, pinned],
        )?;
        Ok(())
    })
    .await
}

/// Close one tab, or with no `id` every unpinned one.
pub async fn close_search_tabs(db: &Db, id: Option<Uuid>) -> Result<()> {
    db.run(move |c| {
        match id {
            Some(id) => c.execute("DELETE FROM search_tabs WHERE id = ?1", params![id])?,
            None => c.execute("DELETE FROM search_tabs WHERE NOT pinned", [])?,
        };
        Ok(())
    })
    .await
}
