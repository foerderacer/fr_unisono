//! Opt-in, local invoice review for a team's Exchange Inbox.
mod analysis;
mod decision;
mod document;
mod exchange;
mod jev;
mod review;
pub use document::InvoiceFields;
pub use review::{CheckStatus, InvoiceCandidate, InvoiceCheck, InvoiceLabel};
#[cfg(test)]
mod tests;

use chrono::Utc;
use fr_core::{FrError, Result};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use specta::Type;
use uuid::Uuid;

use super::{FinanceEntry, FinanceEntryKind, FinanceLedger, UpsertFinanceEntryRequest, sqlite_err};

const KEY_ERROR: &str =
    "Couldn't access your computer's secure password store. Reconnect your mailbox.";
const BUSY: &str = "A mailbox check is in progress. Try again shortly.";

#[derive(Deserialize, Type)]
pub struct MailLogin {
    server: String,
    username: String,
    password: String,
}

#[derive(Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum MailAction {
    Connect(MailLogin),
    Check,
    Disconnect,
    Dismiss(String),
    Label { id: String, label: InvoiceLabel },
    SetJevKey(String),
    ClearJevKey,
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct MailReview {
    username: Option<String>,
    last_check: Option<String>,
    more: bool,
    problem: Option<String>,
    auto_added: u32,
    jev_connected: bool,
    candidates: Vec<InvoiceCandidate>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct StoredAnalysis {
    score: i32,
    checks: Vec<InvoiceCheck>,
    summary: String,
    auto_add: bool,
    fields: InvoiceFields,
}

#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Attachment {
    pub id: String,
    pub name: String,
    pub content_type: String,
}

impl Attachment {
    fn is_document(&self) -> bool {
        !self.id.is_empty()
            && self.name.rsplit_once('.').is_some_and(|(_, ext)| {
                ext.eq_ignore_ascii_case("pdf") || ext.eq_ignore_ascii_case("xml")
            })
    }
}

#[derive(Default)]
pub(super) struct Message {
    pub id: String,
    pub sender: String,
    pub subject: String,
    pub received: String,
    pub attachments: Vec<Attachment>,
    pub body: String,
    pub too_large: bool,
}

fn invoice_term(text: &str) -> bool {
    text.to_lowercase()
        .split(|c: char| !c.is_alphabetic())
        .any(|word| {
            matches!(
                word,
                "invoice"
                    | "invoices"
                    | "rechnung"
                    | "rechnungen"
                    | "rechnungskopie"
                    | "rechnungsnummer"
                    | "rechnungsnr"
                    | "rechnungsbetrag"
                    | "xrechnung"
                    | "zugferd"
                    | "schlussrechnung"
                    | "abschlagsrechnung"
                    | "teilrechnung"
            )
        })
}

impl Message {
    fn reason(&self) -> Option<String> {
        if self.too_large {
            return Some("Oversized message ? open in webmail".into());
        }
        if let Some(name) = self
            .attachments
            .iter()
            .find(|f| f.is_document() && invoice_term(&f.name))
            .map(|f| f.name.as_str())
        {
            return Some(format!(
                "{}{}",
                review::ATTACHMENT_PREFIX,
                name.chars().take(180).collect::<String>()
            ));
        }
        if invoice_term(&self.subject) {
            return Some("Invoice wording in the subject".into());
        }
        let body = self.body.to_lowercase();
        if invoice_term(&body)
            || ["amount due", "zahlbar bis", "invoice attached"]
                .iter()
                .any(|phrase| body.contains(phrase))
        {
            return Some("Invoice wording in the message".into());
        }
        None
    }

    /// Recall net for invoices whose wording never appears in the attachment name,
    /// subject or email body. Only local extraction decides whether to promote them.
    fn needs_content_check(&self) -> bool {
        let document_attachment = self.attachments.iter().any(Attachment::is_document);
        let body = self.body.to_lowercase();
        let financial_clue = body.contains('€')
            || body.contains("iban")
            || body.contains("zahlbar")
            || body.contains("betrag")
            || body.contains("amount")
            || body.contains("due");
        document_attachment || financial_clue
    }
}

pub(super) fn initialize(conn: &Connection) -> Result<()> {
    conn.execute_batch("
        CREATE TABLE IF NOT EXISTS finance_mail (
            scope TEXT PRIMARY KEY, server TEXT NOT NULL, username TEXT NOT NULL,
            cursor TEXT NOT NULL, more INTEGER NOT NULL, last_check TEXT,
            next_check INTEGER NOT NULL, problem TEXT
        );
        CREATE TABLE IF NOT EXISTS finance_candidates (
            id TEXT PRIMARY KEY, scope TEXT NOT NULL, mailbox TEXT NOT NULL,
            message_id TEXT NOT NULL, attachment_id TEXT, sender TEXT NOT NULL, subject TEXT NOT NULL,
            received TEXT NOT NULL, reason TEXT NOT NULL, decision TEXT
        );
        CREATE INDEX IF NOT EXISTS finance_queue ON finance_candidates(scope, decision, received DESC);
        CREATE TABLE IF NOT EXISTS finance_mail_labels (
            candidate TEXT PRIMARY KEY REFERENCES finance_candidates(id) ON DELETE CASCADE,
            invoice INTEGER NOT NULL CHECK(invoice IN (0,1)),
            kind TEXT NOT NULL DEFAULT 'ranking'
        );
        CREATE TABLE IF NOT EXISTS finance_mail_staging (
            id TEXT PRIMARY KEY, scope TEXT NOT NULL, mailbox TEXT NOT NULL,
            message_id TEXT NOT NULL, sender TEXT NOT NULL, subject TEXT NOT NULL,
            received TEXT NOT NULL, body TEXT, attachments_json TEXT,
            done INTEGER NOT NULL DEFAULT 0, next_try INTEGER,
            UNIQUE(scope, mailbox, message_id)
        );
        CREATE TABLE IF NOT EXISTS finance_meta (
            key TEXT PRIMARY KEY, value TEXT NOT NULL
        );
        CREATE INDEX IF NOT EXISTS finance_staging_queue
            ON finance_mail_staging(scope, done, received DESC);
    ").map_err(sqlite_err)?;
    let columns: Vec<String> = conn
        .prepare("PRAGMA table_info(finance_candidates)")
        .map_err(sqlite_err)?
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(sqlite_err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(sqlite_err)?;
    for (column, definition) in [
        ("analysis_state", "TEXT"),
        ("analysis_json", "TEXT"),
        ("attachment_id", "TEXT"),
        ("attachment_name", "TEXT"),
        ("attachment_path", "TEXT"),
        ("fingerprint", "TEXT"),
        ("body", "TEXT"),
        ("attachments_json", "TEXT"),
        ("auto_added", "INTEGER NOT NULL DEFAULT 0"),
        ("invoice_identity", "TEXT"),
        ("entry_id", "TEXT"),
        ("analysis_next_try", "INTEGER"),
    ] {
        if !columns.iter().any(|c| c == column) {
            conn.execute(
                &format!("ALTER TABLE finance_candidates ADD COLUMN {column} {definition}"),
                [],
            )
            .map_err(sqlite_err)?;
        }
    }
    let staging_columns: Vec<String> = conn
        .prepare("PRAGMA table_info(finance_mail_staging)")
        .map_err(sqlite_err)?
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(sqlite_err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(sqlite_err)?;
    let label_columns: Vec<String> = conn
        .prepare("PRAGMA table_info(finance_mail_labels)")
        .map_err(sqlite_err)?
        .query_map([], |r| r.get::<_, String>(1))
        .map_err(sqlite_err)?
        .collect::<rusqlite::Result<_>>()
        .map_err(sqlite_err)?;
    if !label_columns.iter().any(|c| c == "kind") {
        conn.execute(
            "ALTER TABLE finance_mail_labels ADD COLUMN kind TEXT NOT NULL DEFAULT 'ranking'",
            [],
        )
        .map_err(sqlite_err)?;
    }
    // Backfill after the ALTER TABLE using the fresh schema (not the pre-migration list).
    conn.execute(
        "UPDATE finance_candidates SET entry_id=decision
         WHERE entry_id IS NULL AND length(decision)=36
           AND decision GLOB '????????-????-????-????-????????????'",
        [],
    )
    .map_err(sqlite_err)?;
    if !staging_columns.iter().any(|c| c == "next_try") {
        conn.execute(
            "ALTER TABLE finance_mail_staging ADD COLUMN next_try INTEGER",
            [],
        )
        .map_err(sqlite_err)?;
    }
    // Prefer the complete linked invoice row over an arbitrary minimum ID.
    // Copy at most one label if the survivor lacks one, then remove the losing
    // labels explicitly (foreign key enforcement varies on older databases).
    let tx = conn.unchecked_transaction().map_err(sqlite_err)?;
    tx.execute_batch(
        "CREATE TEMP TABLE candidate_merge AS
           SELECT c.id, first_value(c.id) OVER (
               PARTITION BY c.scope,c.mailbox,c.message_id,ifnull(c.attachment_id,'')
               ORDER BY (e.id IS NOT NULL) DESC, (c.entry_id IS NOT NULL) DESC,
                        (c.decision IS NOT NULL) DESC, coalesce(l.kind='accepted',0) DESC,
                        (l.candidate IS NOT NULL) DESC, c.id
           ) AS winner
           FROM finance_candidates c
           LEFT JOIN finance_entries e ON e.id=c.entry_id AND e.account_scope=c.scope
           LEFT JOIN finance_mail_labels l ON l.candidate=c.id;
         DELETE FROM candidate_merge WHERE id=winner;
         -- Never transfer manual acceptance between candidates. The original
         -- evidence must belong to the surviving row and its own ledger link.
         INSERT OR IGNORE INTO finance_mail_labels(candidate,invoice,kind)
           SELECT m.winner,l.invoice,l.kind FROM candidate_merge m
           JOIN finance_mail_labels l ON l.candidate=m.id
           WHERE l.kind='ranking' ORDER BY m.id;
         DELETE FROM finance_mail_labels WHERE candidate IN (SELECT id FROM candidate_merge);
         DELETE FROM finance_candidates WHERE id IN (SELECT id FROM candidate_merge);
         DROP TABLE candidate_merge;
         UPDATE finance_candidates SET attachment_id=NULL WHERE attachment_id='';
         UPDATE finance_candidates SET decision=entry_id
           WHERE decision IS NULL AND entry_id IS NOT NULL;
         CREATE UNIQUE INDEX IF NOT EXISTS finance_candidate_identity
             ON finance_candidates(scope, mailbox, message_id, ifnull(attachment_id,''));",
    )
    .map_err(sqlite_err)?;
    tx.commit().map_err(sqlite_err)?;
    // Migrate the legacy single last_mailbox key (scope\0mailbox) to per-account keys.
    let legacy_mailbox: Option<String> = conn
        .query_row(
            "SELECT value FROM finance_meta WHERE key='last_mailbox'",
            [],
            |r| r.get::<_, String>(0),
        )
        .optional()
        .unwrap_or(None);
    if let Some((scope, mailbox)) = legacy_mailbox.as_deref().and_then(|v| v.split_once('\0')) {
        let _ = conn.execute(
            "INSERT OR IGNORE INTO finance_meta(key,value) VALUES (?1,?2)",
            params![format!("last_mailbox\0{scope}"), mailbox],
        );
        let _ = conn.execute("DELETE FROM finance_meta WHERE key='last_mailbox'", []);
    }

    // Rebuild older tables whose uniqueness excluded attachment_id so a single
    // message can carry multiple invoice candidates.
    let table_sql: Option<String> = conn
        .query_row(
            "SELECT sql FROM sqlite_master WHERE type='table' AND name='finance_candidates'",
            [],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_err)?;
    if table_sql
        .as_deref()
        .is_some_and(|sql| sql.contains("UNIQUE(scope, mailbox, message_id)"))
    {
        conn.execute_batch(
            "BEGIN;
             ALTER TABLE finance_candidates RENAME TO finance_candidates_old;
             CREATE TABLE finance_candidates (
                 id TEXT PRIMARY KEY, scope TEXT NOT NULL, mailbox TEXT NOT NULL,
                 message_id TEXT NOT NULL, sender TEXT NOT NULL, subject TEXT NOT NULL,
                 received TEXT NOT NULL, reason TEXT NOT NULL, decision TEXT,
                 analysis_state TEXT, analysis_json TEXT, attachment_id TEXT,
                 attachment_name TEXT, attachment_path TEXT, fingerprint TEXT,
                 body TEXT, attachments_json TEXT, auto_added INTEGER NOT NULL DEFAULT 0,
                 invoice_identity TEXT, entry_id TEXT, analysis_next_try INTEGER
             );
             INSERT INTO finance_candidates
             SELECT id,scope,mailbox,message_id,sender,subject,received,reason,decision,
                    analysis_state,analysis_json,attachment_id,attachment_name,attachment_path,
                    fingerprint,body,attachments_json,auto_added,invoice_identity,entry_id,analysis_next_try
             FROM finance_candidates_old;
             CREATE TABLE finance_mail_labels_new (
                 candidate TEXT PRIMARY KEY REFERENCES finance_candidates(id) ON DELETE CASCADE,
                 invoice INTEGER NOT NULL CHECK(invoice IN (0,1)),
                 kind TEXT NOT NULL DEFAULT 'ranking'
             );
             INSERT INTO finance_mail_labels_new SELECT * FROM finance_mail_labels;
             DROP TABLE finance_mail_labels;
             ALTER TABLE finance_mail_labels_new RENAME TO finance_mail_labels;
             DROP TABLE finance_candidates_old;
             CREATE UNIQUE INDEX IF NOT EXISTS finance_candidate_identity
                 ON finance_candidates(scope, mailbox, message_id, ifnull(attachment_id,''));
             CREATE INDEX IF NOT EXISTS finance_queue ON finance_candidates(scope, decision, received DESC);
             COMMIT;",
        )
        .map_err(sqlite_err)?;
    }
    backfill_mixed_attachments(conn)
}

/// Older builds checkpointed the whole message after matching one file.
/// Queue unseen siblings once from cached metadata, without replaying mail or
/// changing existing reviews, retry timers, or Exchange sync cursors.
fn backfill_mixed_attachments(conn: &Connection) -> Result<()> {
    let tx = conn.unchecked_transaction().map_err(sqlite_err)?;
    // Older versions silently finished staged scans with no readable text.
    // Revisit those batches once. Recall skips files already in the queue.
    if tx.execute(
        "INSERT OR IGNORE INTO finance_meta(key,value) VALUES ('unreadable_attachments_v1','1')",
        [],
    ).map_err(sqlite_err)? == 1 {
        tx.execute(
            "UPDATE finance_mail_staging SET done=0
             WHERE done=1 AND attachments_json NOT IN ('','[]')",
            [],
        ).map_err(sqlite_err)?;
    }
    if tx
        .execute(
            "INSERT OR IGNORE INTO finance_meta(key,value) VALUES ('mixed_attachments_v1','1')",
            [],
        )
        .map_err(sqlite_err)?
        == 0
    {
        return tx.commit().map_err(sqlite_err);
    }
    {
        let mut query = tx
            .prepare(
                "SELECT scope,mailbox,message_id,sender,subject,received,body,attachments_json
             FROM finance_candidates WHERE attachments_json IS NOT NULL AND attachments_json!='[]'
             ORDER BY scope,mailbox,message_id, length(attachments_json) DESC,id",
            )
            .map_err(sqlite_err)?;
        let mut rows = query.query([]).map_err(sqlite_err)?;
        let mut previous = None;
        while let Some(row) = rows.next().map_err(sqlite_err)? {
            let key = (
                row.get::<_, String>(0).map_err(sqlite_err)?,
                row.get::<_, String>(1).map_err(sqlite_err)?,
                row.get::<_, String>(2).map_err(sqlite_err)?,
            );
            if previous.as_ref() == Some(&key) {
                continue;
            }
            let Ok(files) = serde_json::from_str::<Vec<Attachment>>(
                &row.get::<_, String>(7).map_err(sqlite_err)?,
            ) else {
                continue;
            };
            previous = Some(key.clone());
            if files.iter().filter(|a| a.is_document()).count() < 2 {
                continue;
            }
            let (scope, mailbox, message_id) = key;
            let mut existing = tx.prepare_cached(
                "SELECT attachment_id FROM finance_candidates WHERE scope=?1 AND mailbox=?2 AND message_id=?3"
            ).map_err(sqlite_err)?;
            let ids = existing
                .query_map(params![scope, mailbox, message_id], |r| {
                    r.get::<_, Option<String>>(0)
                })
                .map_err(sqlite_err)?
                .collect::<rusqlite::Result<Vec<_>>>()
                .map_err(sqlite_err)?;
            let primary = analysis::best_attachment(&files);
            let remaining: Vec<_> = files
                .iter()
                .filter(|a| {
                    a.is_document()
                        && !ids.iter().any(|id| {
                            id.as_deref().or_else(|| primary.map(|p| p.id.as_str())) == Some(&a.id)
                        })
                })
                .collect();
            if remaining.is_empty() {
                continue;
            }
            tx.execute(
                "INSERT INTO finance_mail_staging
                 (id,scope,mailbox,message_id,sender,subject,received,body,attachments_json)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
                 ON CONFLICT(scope,mailbox,message_id) DO NOTHING",
                params![
                    Uuid::new_v4().to_string(),
                    scope,
                    mailbox,
                    message_id,
                    row.get::<_, String>(3).map_err(sqlite_err)?,
                    row.get::<_, String>(4).map_err(sqlite_err)?,
                    row.get::<_, String>(5).map_err(sqlite_err)?,
                    row.get::<_, Option<String>>(6).map_err(sqlite_err)?,
                    serde_json::to_string(&remaining)?
                ],
            )
            .map_err(sqlite_err)?;
        }
    }
    tx.commit().map_err(sqlite_err)
}

static JEV_REQUEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Serializes Jev uploads with key withdrawal so removing the key cannot race
/// with a classification request that already read it.
pub(super) fn classify_with_consent<T, F>(scope: &str, classify: F) -> Option<T>
where
    F: FnOnce(&str) -> T,
{
    let _guard = JEV_REQUEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let key = jev_api_key(scope).ok().flatten()?;
    Some(classify(&key))
}

/// Manually entered and pre-mail ledger rows may only record a number in
/// their description. Avoid treating generic descriptions as invoice IDs.
pub(super) fn description_identity(vendor: &str, description: &str) -> Option<String> {
    static NUMBER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)\b(?:invoice|rechnung)(?:s?[\s.-]*(?:number|nummer|no|nr)\.?)?[\s:\#-]+
            ([a-z0-9][a-z0-9./_-]{0,79})(?:\s|[,;:·]|$)
            | ^\s*\#?([a-z0-9][a-z0-9./_-]{0,79})\s*$",
        )
        .expect("ledger invoice reference")
    });
    for cap in NUMBER.captures_iter(description) {
        let token = cap.get(1).or_else(|| cap.get(2))?;
        let number = token.as_str().trim_end_matches('.');
        if number.bytes().any(|c| c.is_ascii_digit()) {
            return decision::invoice_key(Some(vendor), Some(number));
        }
    }
    None
}

/// Shared by the preview assessment and the final transaction. Include
/// legacy rows without rewriting descriptions or inferring supplier trust.
pub(super) fn ledger_invoice_keys(
    db: &Connection,
    scope: &str,
    exclude_id: Option<&str>,
) -> Result<std::collections::HashSet<String>> {
    let mut query = db
        .prepare(
            "SELECT invoice_identity,vendor,description FROM finance_entries
         WHERE account_scope=?1 AND kind='invoice' AND (?2 IS NULL OR id<>?2)",
        )
        .map_err(sqlite_err)?;
    let mut rows = query
        .query(params![scope, exclude_id])
        .map_err(sqlite_err)?;
    let mut keys = std::collections::HashSet::new();
    while let Some(row) = rows.next().map_err(sqlite_err)? {
        if let Some(key) = row.get::<_, Option<String>>(0).map_err(sqlite_err)? {
            keys.insert(key);
        }
        let vendor: String = row.get(1).map_err(sqlite_err)?;
        let description: String = row.get(2).map_err(sqlite_err)?;
        if let Some(key) = description_identity(&vendor, &description) {
            keys.insert(key);
        }
    }
    Ok(keys)
}

pub(super) fn active_mailbox_from_db(db: &Connection, scope: &str) -> Result<Option<String>> {
    let row: Option<(String, String)> = db
        .query_row(
            "SELECT server,username FROM finance_mail WHERE scope=?1",
            [scope],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(sqlite_err)?;
    if let Some((server, username)) = row {
        return Ok(Some(
            MailLogin {
                server,
                username,
                password: String::new(),
            }
            .key(scope),
        ));
    }
    let stored: Option<String> = db
        .query_row(
            "SELECT value FROM finance_meta WHERE key=?1",
            [format!("last_mailbox\0{scope}")],
            |r| r.get(0),
        )
        .optional()
        .map_err(sqlite_err)?;
    Ok(stored)
}

fn invalid(message: &str) -> FrError {
    FrError::InvalidInput(message.into())
}

pub(super) fn resolve(
    conn: &Connection,
    scope: &str,
    mailbox: Option<&str>,
    id: &str,
    decision: &str,
) -> Result<()> {
    let count = conn
        .execute(
            "UPDATE finance_candidates SET decision=?4
        WHERE scope=?1 AND (?2 IS NULL OR mailbox=?2) AND id=?3 AND decision IS NULL
          AND NOT EXISTS (SELECT 1 FROM finance_mail_labels
            WHERE candidate=?3 AND (invoice=0 OR ?4='dismissed'))",
            params![scope, mailbox, id, decision],
        )
        .map_err(sqlite_err)?;
    if count == 0 {
        return Err(invalid(
            "This message has already been reviewed or is unavailable.",
        ));
    }
    if decision == "entry" {
        // Only explicit human acceptance establishes supplier/IBAN trust;
        // automatic additions must never bootstrap their own trust history.
        // The caller's ledger transaction rolls this example back if saving fails.
        conn.execute(
            "INSERT INTO finance_mail_labels(candidate,invoice,kind) VALUES (?1,1,'accepted')
             ON CONFLICT(candidate) DO UPDATE SET invoice=1,kind='accepted'",
            [id],
        )
        .map_err(sqlite_err)?;
    }
    Ok(())
}

const FINANCE_SERVICE: &str = "de.foerderacer.fr-unisono.finance";
const LEGACY_FINANCE_SERVICE: &str = "de.foerderacer.fr-universal-app.finance";
const JEV_SERVICE: &str = "de.foerderacer.fr-unisono.finance.jev";
const LEGACY_JEV_SERVICE: &str = "de.foerderacer.fr-universal-app.finance.jev";
const JEV_KEY_ID: &str = "typesafe-api-key";

fn jev_credential(scope: &str) -> Result<keyring::Entry> {
    let account = format!("{:x}:jev", Sha256::digest(scope.as_bytes()));
    keyring::Entry::new(JEV_SERVICE, &account).map_err(|_| invalid(KEY_ERROR))
}

/// Jev opt-in and credentials are strictly scoped to the signed-in account.
fn jev_api_key(scope: &str) -> Result<Option<String>> {
    match jev_credential(scope)?.get_password() {
        Ok(key) => Ok(Some(key)),
        Err(keyring::Error::NoEntry) => Ok(None),
        Err(_) => Err(invalid(KEY_ERROR)),
    }
}

impl MailLogin {
    fn key(&self, scope: &str) -> String {
        let identity = format!("{scope}\0{}\0{}", self.server, self.username);
        format!("{:x}", Sha256::digest(identity))
    }

    fn credential(&self, scope: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(FINANCE_SERVICE, &self.key(scope)).map_err(|_| invalid(KEY_ERROR))
    }

    fn password(&self, scope: &str) -> Result<Option<String>> {
        let entry = self.credential(scope)?;
        match entry.get_password() {
            Ok(password) => Ok(Some(password)),
            Err(keyring::Error::NoEntry) => {
                let legacy = keyring::Entry::new(LEGACY_FINANCE_SERVICE, &self.key(scope))
                    .map_err(|_| invalid(KEY_ERROR))?;
                match legacy.get_password() {
                    Ok(password) => {
                        let _ = entry.set_password(&password);
                        Ok(Some(password))
                    }
                    Err(keyring::Error::NoEntry) => Ok(None),
                    Err(_) => Err(invalid(KEY_ERROR)),
                }
            }
            Err(_) => Err(invalid(KEY_ERROR)),
        }
    }
}

impl FinanceLedger {
    pub fn mail_review(&self, scope: &str) -> Result<MailReview> {
        let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut review = MailReview {
            username: None,
            last_check: None,
            more: false,
            problem: None,
            auto_added: 0,
            jev_connected: jev_api_key(scope)?.is_some(),
            candidates: Vec::new(),
        };
        db.query_row(
            "SELECT username, last_check, more, problem FROM finance_mail WHERE scope=?1",
            [scope],
            |r| {
                review.username = r.get(0)?;
                review.last_check = r.get(1)?;
                review.more = r.get(2)?;
                review.problem = r.get(3)?;
                Ok(())
            },
        )
        .optional()
        .map_err(sqlite_err)?;
        review.auto_added = db
            .query_row(
                "SELECT count(*) FROM finance_candidates
                 WHERE scope=?1 AND auto_added=1",
                [scope],
                |r| r.get(0),
            )
            .unwrap_or(0);
        let mailbox = active_mailbox_from_db(&db, scope)?;
        review.candidates = review::queue(&db, scope, mailbox.as_deref())?;
        Ok(review)
    }

    pub fn accept_invoice(
        &self,
        scope: &str,
        candidate: &str,
        input: UpsertFinanceEntryRequest,
    ) -> Result<FinanceEntry> {
        if input.id.is_some() || input.kind != FinanceEntryKind::Invoice {
            return Err(invalid("Review the message as a new invoice."));
        }
        let state: Option<String> = self
            .conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .query_row(
                "SELECT analysis_state FROM finance_candidates WHERE scope=?1 AND id=?2",
                params![scope, candidate],
                |r| r.get(0),
            )
            .optional()
            .map_err(sqlite_err)?
            .flatten();
        if !matches!(state.as_deref(), Some("done") | Some("retry")) {
            return Err(invalid(
                "Wait for automatic verification before saving this message.",
            ));
        }
        self.save_entry(scope, input, Some((candidate, false)))
    }

    pub fn mail_action(&self, scope: &str, action: MailAction) -> Result<()> {
        match action {
            MailAction::Label { id, label } => {
                let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
                let mailbox = active_mailbox_from_db(&db, scope)?;
                review::label(&db, scope, mailbox.as_deref(), &id, label)
            }
            MailAction::Dismiss(id) => {
                let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
                let mailbox = active_mailbox_from_db(&db, scope)?;
                resolve(&db, scope, mailbox.as_deref(), &id, "dismissed")
            }
            MailAction::Check => self.scan_inbox(scope, true),
            MailAction::SetJevKey(api_key) => {
                let _guard = JEV_REQUEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                let api_key = api_key.trim().to_owned();
                if api_key.len() < 16 || api_key.bytes().any(|b| b.is_ascii_control()) {
                    return Err(invalid("Enter a valid TypeSafe API key."));
                }
                jev_credential(scope)?
                    .set_password(&api_key)
                    .map_err(|_| invalid(KEY_ERROR))?;
                for service in [JEV_SERVICE, LEGACY_JEV_SERVICE] {
                    if let Ok(entry) = keyring::Entry::new(service, JEV_KEY_ID) {
                        let _ = entry.delete_credential();
                    }
                }
                Ok(())
            }
            MailAction::ClearJevKey => {
                let _guard = JEV_REQUEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                for service in [JEV_SERVICE, LEGACY_JEV_SERVICE] {
                    if let Ok(entry) = keyring::Entry::new(service, JEV_KEY_ID) {
                        let _ = entry.delete_credential();
                    }
                }
                match jev_credential(scope)?.delete_credential() {
                    Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
                    Err(_) => Err(invalid(KEY_ERROR)),
                }
            }
            MailAction::Connect(mut login) => {
                let _guard = self.mail_scan.try_lock().map_err(|_| invalid(BUSY))?;
                if self.connection(scope, false)?.is_some() {
                    return Err(invalid("Disconnect the current mailbox first."));
                }
                login.server = exchange::origin(&login.server).map_err(invalid)?;
                login.username = login.username.trim().to_owned();
                if login.username.is_empty() || login.password.is_empty() {
                    return Err(invalid("Enter the team mailbox login and password."));
                }
                // Validate before persisting either the login or the first batch.
                let page = exchange::read(&login, "").map_err(invalid)?;
                let credential = login.credential(scope)?;
                credential
                    .set_password(&login.password)
                    .map_err(|_| invalid(KEY_ERROR))?;
                if let Err(err) = self.save_page(scope, &login, page, true) {
                    let _ = credential.delete_credential();
                    return Err(err);
                }
                Ok(())
            }
            MailAction::Disconnect => {
                let _jev_guard = JEV_REQUEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
                let _analysis_guard = self.analysis_scan.try_lock().map_err(|_| invalid(BUSY))?;
                let _guard = self.mail_scan.try_lock().map_err(|_| invalid(BUSY))?;
                if let Some((login, _)) = self.connection(scope, false)? {
                    let _ = keyring::Entry::new(LEGACY_FINANCE_SERVICE, &login.key(scope))
                        .and_then(|e| e.delete_credential());
                    if let Ok(entry) = jev_credential(scope) {
                        let _ = entry.delete_credential();
                    }
                    match login.credential(scope)?.delete_credential() {
                        Ok(()) | Err(keyring::Error::NoEntry) => (),
                        Err(_) => return Err(invalid(KEY_ERROR)),
                    }
                    {
                        let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
                        if let Some(mailbox) = active_mailbox_from_db(&db, scope)? {
                            let _ = db.execute(
                                "INSERT OR REPLACE INTO finance_meta(key,value) VALUES (?1,?2)",
                                [format!("last_mailbox\0{scope}"), mailbox],
                            );
                        }
                        db.execute("DELETE FROM finance_mail WHERE scope=?1", [scope])
                            .map_err(sqlite_err)?;
                    }
                }
                Ok(())
            }
        }
    }

    fn connection(&self, scope: &str, due_only: bool) -> Result<Option<(MailLogin, String)>> {
        let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        db.query_row(
            "SELECT server,username,cursor FROM finance_mail
            WHERE scope=?1 AND (NOT ?2 OR next_check BETWEEN 0 AND ?3)",
            params![scope, due_only, Utc::now().timestamp()],
            |r| {
                Ok((
                    MailLogin {
                        server: r.get(0)?,
                        username: r.get(1)?,
                        password: String::new(),
                    },
                    r.get(2)?,
                ))
            },
        )
        .optional()
        .map_err(sqlite_err)
    }

    /// Check a single batch without holding the ledger lock across network or keychain calls.
    pub fn scan_inbox(&self, scope: &str, manual: bool) -> Result<()> {
        let Ok(_guard) = self.mail_scan.try_lock() else {
            return if manual { Err(invalid(BUSY)) } else { Ok(()) };
        };
        let Some((mut login, cursor)) = self.connection(scope, !manual)? else {
            return Ok(());
        };
        login.server = exchange::origin(&login.server).map_err(invalid)?;
        let result = (|| -> std::result::Result<exchange::Page, &'static str> {
            let secret = login
                .password(scope)
                .map_err(|_| KEY_ERROR)?
                .ok_or(KEY_ERROR)?;
            login.password = secret;
            exchange::read(&login, &cursor)
        })();
        match result {
            Ok(page) => self.save_page(scope, &login, page, manual),
            Err(problem) => {
                // Don't keep retrying invalid credentials and lock out the team.
                let next = if matches!(problem, exchange::AUTH | KEY_ERROR) {
                    -1
                } else {
                    Utc::now().timestamp() + 300
                };
                self.record_scan_error(scope, next, problem)?;
                Ok(())
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn record_scan_error_for_test(
        &self,
        scope: &str,
        problem: &'static str,
    ) -> Result<()> {
        self.record_scan_error(scope, Utc::now().timestamp() + 300, problem)
    }

    fn record_scan_error(&self, scope: &str, next: i64, problem: &'static str) -> Result<()> {
        self.conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .execute(
                "UPDATE finance_mail SET
                 next_check=CASE WHEN ?2 >= 0 AND next_check < 0 THEN -1 ELSE ?2 END,
                 problem=CASE WHEN ?2 >= 0 AND next_check < 0 THEN problem ELSE ?3 END
                 WHERE scope=?1",
                params![scope, next, problem],
            )
            .map_err(sqlite_err)?;
        Ok(())
    }

    fn save_page(
        &self,
        scope: &str,
        login: &MailLogin,
        page: exchange::Page,
        allow_clear_pause: bool,
    ) -> Result<()> {
        let mut db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let tx = db.transaction().map_err(sqlite_err)?;
        let mailbox = login.key(scope);
        for message in page.messages {
            let attachments_json = serde_json::to_string(&message.attachments).unwrap_or_default();
            let body = message.body.chars().take(4000).collect::<String>();
            let matches: Vec<&Attachment> = message
                .attachments
                .iter()
                .filter(|a| a.is_document() && invoice_term(&a.name))
                .collect();
            // A subject/body candidate analyzes the best document. With named
            // matches, each named document already has a separate candidate.
            let primary = if matches.is_empty() && message.reason().is_some() {
                analysis::best_attachment(&message.attachments)
            } else {
                None
            };
            let remaining: Vec<_> = message
                .attachments
                .iter()
                .filter(|a| {
                    a.is_document()
                        && !invoice_term(&a.name)
                        && !primary.is_some_and(|p| p.id == a.id)
                })
                .collect();
            if !matches.is_empty() {
                for att in matches {
                    let reason = format!(
                        "{}{}",
                        review::ATTACHMENT_PREFIX,
                        att.name.chars().take(180).collect::<String>()
                    );
                    tx.execute(
                        "INSERT INTO finance_candidates
                        (id,scope,mailbox,message_id,attachment_id,sender,subject,received,reason,body,attachments_json)
                        VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11)
                        ON CONFLICT DO NOTHING",
                        params![
                            Uuid::new_v4().to_string(),
                            scope,
                            mailbox,
                            message.id,
                            att.id,
                            message.sender,
                            message.subject,
                            message.received,
                            reason,
                            body,
                            attachments_json,
                        ],
                    )
                    .map_err(sqlite_err)?;
                }
            } else if let Some(reason) = message.reason() {
                tx.execute(
                    "INSERT INTO finance_candidates
                    (id,scope,mailbox,message_id,attachment_id,sender,subject,received,reason,body,attachments_json)
                    VALUES (?1,?2,?3,?4,NULL,?5,?6,?7,?8,?9,?10)
                    ON CONFLICT DO NOTHING",
                    params![
                        Uuid::new_v4().to_string(),
                        scope,
                        mailbox,
                        message.id,
                        message.sender,
                        message.subject,
                        message.received,
                        reason,
                        body,
                        attachments_json,
                    ],
                )
                .map_err(sqlite_err)?;
            }
            if !remaining.is_empty()
                || (message.reason().is_none() && message.needs_content_check())
            {
                tx.execute(
                    "INSERT INTO finance_mail_staging
                    (id,scope,mailbox,message_id,sender,subject,received,body,attachments_json)
                    VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9)
                    ON CONFLICT(scope,mailbox,message_id) DO NOTHING",
                    params![
                        Uuid::new_v4().to_string(),
                        scope,
                        mailbox,
                        message.id,
                        message.sender,
                        message.subject,
                        message.received,
                        message.body.chars().take(4000).collect::<String>(),
                        serde_json::to_string(&remaining)?
                    ],
                )
                .map_err(sqlite_err)?;
            }
        }
        let now = Utc::now();
        tx.execute(
            "INSERT INTO finance_mail
            (scope,server,username,cursor,more,last_check,next_check)
            VALUES (?1,?2,?3,?4,?5,?6,?7)
            ON CONFLICT(scope) DO UPDATE SET
              server=excluded.server, username=excluded.username,
              cursor=excluded.cursor, more=excluded.more,
              last_check=excluded.last_check,
              next_check=CASE WHEN ?8=1 OR finance_mail.next_check >= 0
                              THEN excluded.next_check ELSE -1 END,
              problem=CASE WHEN ?8=0 AND finance_mail.next_check < 0
                           THEN finance_mail.problem ELSE NULL END",
            params![
                scope,
                login.server,
                login.username,
                page.cursor,
                page.more,
                now.to_rfc3339(),
                now.timestamp() + if page.more { 0 } else { 300 },
                allow_clear_pause
            ],
        )
        .map_err(sqlite_err)?;
        tx.commit().map_err(sqlite_err)
    }
}
