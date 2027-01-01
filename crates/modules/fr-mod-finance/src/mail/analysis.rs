//! Background invoice analysis: inspect the real attachment, ask Jev for a typed
//! classification, run local financial checks, and add verified invoices as Pending.
use std::fs;
use std::path::{Path, PathBuf};

use bytes::Bytes;
use chrono::Utc;
use fr_core::{FrError, Result};
use fr_storage::{CloudPath, LocalFsBackend, StorageBackend};
use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};

use crate::FinanceEntryStatus;

use super::document::{self, DocumentKind, InvoiceFields};
use super::review::CheckStatus;
use super::*;

const MAX_CACHE_BYTES: usize = 20 * 1024 * 1024;

struct Pending {
    id: String,
    mailbox: String,
    message_id: String,
    attachment_id: Option<String>,
    sender: String,
    subject: String,
    received: String,
    body: String,
    attachments_json: String,
}

struct Staged {
    id: String,
    mailbox: String,
    message_id: String,
    sender: String,
    subject: String,
    received: String,
    body: String,
    attachments_json: String,
}

enum StagedMatch<'a> {
    Invoice { structured: bool },
    Unreadable { data: &'a [u8], cache: &'a Path },
    Unavailable,
}

impl FinanceLedger {
    /// Content-based recall net: inspect messages that had no invoice wording so
    /// an invoice with neutral filenames/subject/body is never missed.
    pub fn recall_inbox(&self, scope: &str, limit: usize) -> Result<usize> {
        let Ok(_guard) = self.analysis_scan.try_lock() else {
            return Ok(0);
        };
        let Some(login) = self.login_for(scope)? else {
            return Ok(0);
        };
        let staged = self.staged_candidates(scope, &login.key(scope), limit)?;
        let cache_dir = attachment_cache_dir()?;
        let mut promoted = 0;
        for item in staged {
            if self.auth_paused(scope)? {
                break;
            }
            if self.recall_one(scope, item, &cache_dir, |id| {
                exchange::attachment(&login, id)
            }) {
                promoted += 1;
            }
        }
        Ok(promoted)
    }

    fn login_for(&self, scope: &str) -> Result<Option<MailLogin>> {
        let Some((server, username)) = self.mail_connection(scope)? else {
            return Ok(None);
        };
        let mut login = MailLogin {
            server,
            username,
            password: String::new(),
        };
        login.server = match exchange::origin(&login.server) {
            Ok(origin) => origin,
            Err(_) => return Ok(None),
        };
        let secret = match login.password(scope) {
            Ok(Some(password)) => password,
            _ => return Ok(None),
        };
        login.password = secret;
        Ok(Some(login))
    }

    fn auth_paused(&self, scope: &str) -> Result<bool> {
        let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let paused: Option<bool> = db
            .query_row(
                "SELECT next_check < 0 FROM finance_mail WHERE scope=?1",
                [scope],
                |r| r.get(0),
            )
            .optional()
            .map_err(sqlite_err)?;
        Ok(paused.unwrap_or(true))
    }

    fn pause_on_auth(&self, scope: &str, problem: &'static str) {
        let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let _ = db.execute(
            "UPDATE finance_mail SET next_check=-1,problem=?2 WHERE scope=?1",
            params![scope, problem],
        );
    }

    fn staged_candidates(&self, scope: &str, mailbox: &str, limit: usize) -> Result<Vec<Staged>> {
        let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = db
            .prepare(
                "SELECT id,mailbox,message_id,sender,subject,received,coalesce(body,''),
                        coalesce(attachments_json,'')
                 FROM finance_mail_staging
                 WHERE scope=?1 AND mailbox=?2 AND done=0
                   AND (next_try IS NULL OR next_try <= unixepoch())
                 ORDER BY coalesce(next_try,0), received DESC, id
                 LIMIT ?3",
            )
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![scope, mailbox, limit as i64], |r| {
                Ok(Staged {
                    id: r.get(0)?,
                    mailbox: r.get(1)?,
                    message_id: r.get(2)?,
                    sender: r.get(3)?,
                    subject: r.get(4)?,
                    received: r.get(5)?,
                    body: r.get(6)?,
                    attachments_json: r.get(7)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sqlite_err)
    }

    fn recall_one<F>(&self, scope: &str, item: Staged, cache: &Path, fetch: F) -> bool
    where
        F: Fn(&str) -> std::result::Result<Vec<u8>, &'static str>,
    {
        let attachments: Vec<Attachment> =
            serde_json::from_str(&item.attachments_json).unwrap_or_default();
        let mut promoted = false;
        let mut retry_later = false;
        let candidates = supported_attachments(&attachments);
        for att in candidates {
            // A sibling may still be retrying after this file was reviewed.
            let existing = self
                .conn
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM finance_candidates
                 WHERE scope=?1 AND mailbox=?2 AND message_id=?3 AND attachment_id=?4)",
                    params![scope, item.mailbox, item.message_id, att.id],
                    |r| r.get::<_, bool>(0),
                );
            match existing {
                Ok(true) => continue,
                Err(_) => {
                    retry_later = true;
                    continue;
                }
                Ok(false) => (),
            }
            match fetch(&att.id) {
                Ok(bytes) => {
                    let (fields, document_text) = document::parse_attachment(
                        &att.name,
                        &att.content_type,
                        &bytes,
                        &item.body,
                        &item.sender,
                    );
                    match should_promote(
                        &fields,
                        &item.subject,
                        &item.sender,
                        &item.body,
                        &document_text,
                        scope,
                    ) {
                        Ok(true) => {
                            let outcome = if fields.scanned {
                                StagedMatch::Unreadable {
                                    data: &bytes,
                                    cache,
                                }
                            } else {
                                StagedMatch::Invoice {
                                    structured: fields.structured,
                                }
                            };
                            if self.promote_staged(scope, &item, Some(att), outcome) {
                                promoted = true;
                            } else {
                                retry_later = true;
                            }
                        }
                        Ok(false) => (),
                        Err(()) => {
                            retry_later = true;
                        }
                    }
                }
                Err(problem) => {
                    if problem == exchange::AUTH {
                        self.pause_on_auth(scope, exchange::AUTH);
                        retry_later = true;
                        break;
                    }
                    if exchange::retryable(problem) {
                        retry_later = true;
                    } else if self.promote_staged(scope, &item, Some(att), StagedMatch::Unavailable)
                    {
                        promoted = true;
                    } else {
                        retry_later = true;
                    }
                }
            }
        }
        // Messages staged on body clues alone must be checked even without a document.
        let already_matched = || {
            let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            db.query_row(
                "SELECT EXISTS(SELECT 1 FROM finance_candidates
                 WHERE scope=?1 AND mailbox=?2 AND message_id=?3)",
                params![scope, item.mailbox, item.message_id],
                |r| r.get::<_, bool>(0),
            )
            .unwrap_or(true)
        };
        if !promoted && !item.body.trim().is_empty() && !already_matched() {
            let (fields, document_text) =
                document::from_email(&item.body, &item.sender, &item.subject);
            match should_promote(
                &fields,
                &item.subject,
                &item.sender,
                &item.body,
                &document_text,
                scope,
            ) {
                Ok(true) => {
                    promoted = self.promote_staged(
                        scope,
                        &item,
                        None,
                        StagedMatch::Invoice { structured: false },
                    );
                    retry_later |= !promoted;
                }
                Err(()) => retry_later = true,
                Ok(false) => (),
            }
        }
        let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        if retry_later {
            let _ = db.execute(
                "UPDATE finance_mail_staging SET next_try=unixepoch()+60 WHERE id=?1",
                [item.id],
            );
        } else {
            let _ = db.execute(
                "UPDATE finance_mail_staging SET done=1,next_try=NULL WHERE id=?1",
                [item.id],
            );
        }
        promoted
    }

    fn promote_staged(
        &self,
        scope: &str,
        item: &Staged,
        attachment: Option<&Attachment>,
        outcome: StagedMatch<'_>,
    ) -> bool {
        let id = Uuid::new_v4().to_string();
        let mut path = None;
        let mut fingerprint = None;
        let reason = match outcome {
            StagedMatch::Invoice { structured: true } => {
                "Structured e-invoice found inside attachment"
            }
            StagedMatch::Invoice { structured: false } => {
                "Invoice wording found inside attachment or message"
            }
            StagedMatch::Unavailable => {
                "The attachment couldn't be downloaded. Check the original in webmail."
            }
            StagedMatch::Unreadable { data, cache } => {
                fingerprint = Some(format!("{:x}", Sha256::digest(data)));
                if data.len() <= MAX_CACHE_BYTES
                    && let Some(file) = attachment
                {
                    path = save_original(cache, &id, &file.name, data).ok();
                }
                if path.is_some() {
                    "Finance couldn't read the attachment. Check the original before adding it."
                } else {
                    "Finance couldn't read or save the attachment. Check the original in webmail."
                }
            }
        };
        // Finish exceptions in the same insert, retaining the exact bytes that
        // failed extraction even if the message subsequently moves or disappears.
        let exception = !matches!(outcome, StagedMatch::Invoice { .. });
        let analysis = if exception {
            let mut fields = document::from_email(&item.body, &item.sender, &item.subject).0;
            fields.scanned = matches!(outcome, StagedMatch::Unreadable { .. });
            let Ok(json) = serde_json::to_string(&StoredAnalysis {
                fields,
                score: 0,
                auto_add: false,
                summary: "Review required".into(),
                checks: vec![InvoiceCheck {
                    name: "Attachment".into(),
                    status: CheckStatus::Warning,
                    detail: reason.into(),
                }],
            }) else {
                return false;
            };
            Some(json)
        } else {
            None
        };
        let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        db.execute(
            "INSERT INTO finance_candidates
            (id,scope,mailbox,message_id,attachment_id,sender,subject,received,reason,body,attachments_json,
             analysis_state,analysis_json,attachment_name,attachment_path,fingerprint)
            VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16)
            ON CONFLICT DO NOTHING",
            params![
                id,
                scope,
                item.mailbox,
                item.message_id,
                attachment.map(|a| &a.id),
                item.sender,
                item.subject,
                item.received,
                reason,
                item.body.chars().take(4000).collect::<String>(),
                item.attachments_json,
                exception.then_some("done"),
                analysis,
                attachment.map(|a| &a.name),
                path.as_ref().map(|p| p.to_string_lossy()),
                fingerprint,
            ],
        )
        .is_ok()
    }

    /// Inspect up to `limit` unread candidates. Runs one attachment download at a time.
    pub fn analyze_inbox(&self, scope: &str, limit: usize) -> Result<Vec<String>> {
        let Ok(_guard) = self.analysis_scan.try_lock() else {
            return Ok(Vec::new());
        };
        let Some(login) = self.login_for(scope)? else {
            return Ok(Vec::new());
        };
        let pending = self.pending_candidates(scope, &login.key(scope), limit)?;
        let cache_dir = attachment_cache_dir()?;
        let mut added = Vec::new();
        for item in pending {
            if self.auth_paused(scope)? {
                break;
            }
            let history = {
                let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
                history(&db, scope, &login.key(scope))
            };
            if let Some(entry_id) = self.analyze_one(scope, &login, &history, &cache_dir, item) {
                added.push(entry_id);
            }
        }
        Ok(added)
    }

    fn mail_connection(&self, scope: &str) -> Result<Option<(String, String)>> {
        let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        db.query_row(
            "SELECT server,username FROM finance_mail WHERE scope=?1 AND next_check >= 0",
            [scope],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(sqlite_err)
    }

    fn pending_candidates(&self, scope: &str, mailbox: &str, limit: usize) -> Result<Vec<Pending>> {
        let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mut stmt = db
            .prepare(
                "SELECT id,mailbox,message_id,attachment_id,sender,subject,received,coalesce(body,''),
                        coalesce(attachments_json,'')
                 FROM finance_candidates
                 WHERE scope=?1 AND mailbox=?2 AND decision IS NULL
                   AND (analysis_state IS NULL
                        OR (analysis_state='retry'
                            AND (analysis_next_try IS NULL OR analysis_next_try <= unixepoch())))
                 ORDER BY (reason LIKE 'Attachment · %') DESC, received DESC, id
                 LIMIT ?3",
            )
            .map_err(sqlite_err)?;
        let rows = stmt
            .query_map(params![scope, mailbox, limit as i64], |r| {
                Ok(Pending {
                    id: r.get(0)?,
                    mailbox: r.get(1)?,
                    message_id: r.get(2)?,
                    attachment_id: r.get(3)?,
                    sender: r.get(4)?,
                    subject: r.get(5)?,
                    received: r.get(6)?,
                    body: r.get(7)?,
                    attachments_json: r.get(8)?,
                })
            })
            .map_err(sqlite_err)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sqlite_err)
    }

    fn download_failed(&self, scope: &str, item: &Pending, problem: &'static str) {
        if problem == exchange::AUTH {
            self.pause_on_auth(scope, problem);
            return;
        }
        let retry = exchange::retryable(problem);
        let detail = if retry {
            "Exchange is temporarily unavailable. Finance will retry automatically."
        } else {
            "The invoice attachment couldn't be downloaded. Check the original in webmail."
        };
        let analysis = StoredAnalysis {
            score: 0,
            checks: vec![InvoiceCheck {
                name: "Attachment".into(),
                status: CheckStatus::Warning,
                detail: detail.into(),
            }],
            summary: detail.into(),
            auto_add: false,
            fields: document::from_email(&item.body, &item.sender, &item.subject).0,
        };
        self.store_analysis(
            scope,
            &item.id,
            AnalysisRecord {
                state: if retry { "retry" } else { "done" },
                analysis: &analysis,
                fingerprint: None,
                attachment_path: None,
                attachment_name: None,
            },
        );
    }

    fn analyze_one(
        &self,
        scope: &str,
        login: &MailLogin,
        history: &decision::History,
        cache_dir: &Path,
        item: Pending,
    ) -> Option<String> {
        let mut attachments: Vec<Attachment> =
            serde_json::from_str(&item.attachments_json).unwrap_or_default();
        let mut body = item.body.clone();
        if item.attachments_json.is_empty() && !item.message_id.is_empty() {
            // Older candidates were stored before attachment metadata was cached.
            match exchange::message(login, &item.message_id) {
                Ok(fresh) => {
                    attachments = fresh.attachments;
                    if !fresh.body.is_empty() {
                        body = fresh.body;
                    }
                    let json = serde_json::to_string(&attachments).unwrap_or_default();
                    let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = db.execute(
                        "UPDATE finance_candidates SET attachments_json=?2, body=?3 WHERE id=?1",
                        params![item.id, json, body.chars().take(4000).collect::<String>()],
                    );
                }
                Err(problem) => {
                    self.download_failed(scope, &item, problem);
                    return None;
                }
            }
        }
        let chosen = choose_attachment(&attachments, item.attachment_id.as_deref());
        let mut checks = Vec::new();
        let bytes = match chosen {
            Some(att) => match exchange::attachment(login, &att.id) {
                Ok(data) => Some((att.name.clone(), data)),
                Err(problem) => {
                    self.download_failed(scope, &item, problem);
                    return None;
                }
            },
            None => None,
        };

        let (mut fields, document_text) = match &bytes {
            Some((name, data)) => document::parse_attachment(name, "", data, &body, &item.sender),
            None => document::from_email(&body, &item.sender, &item.subject),
        };

        let mut jev_override = None;
        let mut jev_failed = false;
        {
            let state =
                jev::state_text(&fields, &item.subject, &item.sender, &body, &document_text);
            match super::classify_with_consent(scope, |key| jev::classify(&state, key)) {
                Some(Ok(verdict)) => {
                    let confident = verdict.probability >= 0.8;
                    let status = if confident && verdict.kind == DocumentKind::Invoice {
                        CheckStatus::Pass
                    } else {
                        CheckStatus::Warning
                    };
                    checks.push(InvoiceCheck {
                        name: "Jev classification".into(),
                        status,
                        detail: format!(
                            "{} · {}% probability ({}).",
                            kind_label(verdict.kind),
                            (verdict.probability * 100.0).round() as u32,
                            verdict.model
                        ),
                    });
                    // Jev resolves ambiguous classifications only; it must never
                    // override a locally recognized credit note, reminder or quote.
                    if !fields.structured
                        && verdict.probability >= 0.7
                        && matches!(fields.kind, DocumentKind::Invoice | DocumentKind::Other)
                    {
                        jev_override = Some(verdict.kind);
                    }
                    if let Some(addressed) = verdict.addressed
                        && addressed < 0.3
                        && fields.recipient.is_some()
                    {
                        checks.push(InvoiceCheck {
                            name: "Billing address".into(),
                            status: CheckStatus::Warning,
                            detail: "Jev could not confirm FördeRacer as the recipient.".into(),
                        });
                    }
                }
                Some(Err(problem)) => {
                    jev_failed = true;
                    checks.push(InvoiceCheck {
                        name: "Jev classification".into(),
                        status: CheckStatus::Warning,
                        detail: problem,
                    });
                }
                None => (),
            }
        }
        if let Some(kind) = jev_override {
            fields.kind = kind;
        }

        let mut assessment = decision::assess(&fields, history);
        for check in &checks {
            if check.name == "Jev classification" && check.status == CheckStatus::Pass {
                assessment.score += 15;
            }
        }
        assessment.checks.extend(checks);
        if jev_failed
            || assessment
                .checks
                .iter()
                .any(|c| c.status == CheckStatus::Warning)
        {
            assessment.auto_add = false;
            assessment.summary = "Review required".into();
        }

        let fingerprint = bytes
            .as_ref()
            .map(|(_, data)| format!("{:x}", Sha256::digest(data)));
        if let Some(fp) = &fingerprint {
            let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
            let other: i64 = db
                .query_row(
                    "SELECT count(*) FROM finance_candidates
                     WHERE scope=?1 AND mailbox=?2 AND fingerprint=?3 AND id!=?4",
                    params![scope, item.mailbox, fp, item.id],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            if other > 0 {
                assessment.auto_add = false;
                assessment.summary = "Review required · duplicate attachment".into();
                assessment.checks.push(InvoiceCheck {
                    name: "Duplicate check".into(),
                    status: CheckStatus::Warning,
                    detail: "This exact document was already processed.".into(),
                });
            }
        }

        let (attachment_path, attachment_name) = match (&bytes, chosen) {
            (Some((name, data)), Some(att)) if data.len() <= MAX_CACHE_BYTES => {
                match save_original(cache_dir, &item.id, name, data) {
                    Ok(path) => (
                        Some(path.to_string_lossy().to_string()),
                        Some(att.name.clone()),
                    ),
                    Err(_) => (None, Some(att.name.clone())),
                }
            }
            (_, Some(att)) => (None, Some(att.name.clone())),
            _ => (None, None),
        };
        let analysis = StoredAnalysis {
            score: assessment.score,
            checks: assessment.checks.clone(),
            summary: assessment.summary.clone(),
            auto_add: assessment.auto_add,
            fields,
        };
        self.store_analysis(
            scope,
            &item.id,
            AnalysisRecord {
                state: if jev_failed { "retry" } else { "done" },
                analysis: &analysis,
                fingerprint: fingerprint.as_deref(),
                attachment_path: attachment_path.as_deref(),
                attachment_name: attachment_name.as_deref(),
            },
        );

        if jev_failed {
            return None;
        }

        if assessment.auto_add {
            let req = pending_entry_request(&item, &analysis.fields);
            match self.save_entry(scope, req, Some((&item.id, true))) {
                Ok(entry) => {
                    let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
                    let _ = db.execute(
                        "UPDATE finance_candidates SET auto_added=1,invoice_identity=?2 WHERE id=?1",
                        params![
                            item.id,
                            decision::invoice_key(
                                analysis.fields.vendor.as_deref(),
                                analysis.fields.invoice_number.as_deref()
                            )
                        ],
                    );
                    return Some(entry.id);
                }
                Err(err) => {
                    let mut checks = assessment.checks;
                    checks.push(InvoiceCheck {
                    name: "Ledger save".into(),
                    status: CheckStatus::Warning,
                    detail:
                        "The verified invoice could not be added automatically. Review it manually."
                            .into(),
                });
                    let _ = err;
                    let failed = StoredAnalysis {
                        score: assessment.score,
                        checks,
                        summary: "Review required ? could not add automatically".into(),
                        auto_add: false,
                        fields: analysis.fields,
                    };
                    self.store_analysis(
                        scope,
                        &item.id,
                        AnalysisRecord {
                            state: "done",
                            analysis: &failed,
                            fingerprint: fingerprint.as_deref(),
                            attachment_path: attachment_path.as_deref(),
                            attachment_name: attachment_name.as_deref(),
                        },
                    );
                }
            }
        }
        None
    }

    /// Resolve a cached original for the active account's candidate and read it
    /// for inline preview. Rejects unknown candidates and paths outside the cache.
    pub fn read_candidate_attachment(&self, scope: &str, candidate_id: &str) -> Result<Vec<u8>> {
        let path = self.cached_candidate_path(scope, candidate_id)?;
        read_in_cache(&attachment_cache_dir()?, &path)
    }

    /// Resolve the cached original path for a candidate belonging to `scope`.
    pub fn cached_candidate_path(&self, scope: &str, candidate_id: &str) -> Result<String> {
        let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let mailbox = super::active_mailbox_from_db(&db, scope)?;
        let mailbox = mailbox.ok_or_else(|| invalid("Select a mailbox to open its documents."))?;
        let path: Option<String> = db
            .query_row(
                "SELECT attachment_path FROM finance_candidates
                 WHERE id=?1 AND scope=?2 AND mailbox=?3 AND decision IS NULL AND attachment_path IS NOT NULL",
                params![candidate_id, scope, mailbox],
                |r| r.get(0),
            )
            .optional()
            .map_err(sqlite_err)?;
        drop(db);
        let path = path.ok_or_else(|| invalid("The cached attachment is not available."))?;
        let (validated, _) = validated_cache_file(&attachment_cache_dir()?, &path)?;
        Ok(validated.to_string_lossy().into_owned())
    }

    pub(super) fn store_analysis(&self, scope: &str, candidate: &str, record: AnalysisRecord<'_>) {
        let Ok(json) = serde_json::to_string(record.analysis) else {
            return;
        };
        let db = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let _ = db.execute(
            "UPDATE finance_candidates
             SET analysis_state=?3, analysis_json=?4, fingerprint=?5,
                 analysis_next_try=CASE WHEN ?3='retry' THEN unixepoch()+60 ELSE NULL END,
                 attachment_path=?6, attachment_name=?7, invoice_identity=?8
             WHERE scope=?1 AND id=?2 AND decision IS NULL",
            params![
                scope,
                candidate,
                record.state,
                json,
                record.fingerprint,
                record.attachment_path,
                record.attachment_name,
                decision::invoice_key(
                    record.analysis.fields.vendor.as_deref(),
                    record.analysis.fields.invoice_number.as_deref(),
                )
            ],
        );
    }
}

pub(super) struct AnalysisRecord<'a> {
    pub(super) state: &'a str,
    pub(super) analysis: &'a StoredAnalysis,
    pub(super) fingerprint: Option<&'a str>,
    pub(super) attachment_path: Option<&'a str>,
    pub(super) attachment_name: Option<&'a str>,
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => handle.block_on(f),
        Err(_) => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("tokio runtime")
            .block_on(f),
    }
}

fn read_in_cache(root: &Path, raw: &str) -> Result<Vec<u8>> {
    let (_, cloud) = validated_cache_file(root, raw)?;
    Ok(block_on(LocalFsBackend::new(root).read(&cloud))?.0.to_vec())
}

fn validated_cache_file(root: &Path, raw: &str) -> Result<(PathBuf, CloudPath)> {
    let root = std::fs::canonicalize(root)?;
    let path = std::fs::canonicalize(raw)
        .map_err(|_| FrError::InvalidInput("The cached attachment is not available.".into()))?;
    let relative = path
        .strip_prefix(&root)
        .map_err(|_| FrError::InvalidInput("The cached attachment is not available.".into()))?;
    let name = relative
        .to_str()
        .filter(|s| !s.contains(['/', '\\']))
        .filter(|s| {
            s.rsplit_once('.')
                .is_some_and(|(_, ext)| matches!(ext.to_ascii_lowercase().as_str(), "pdf" | "xml"))
        })
        .ok_or_else(|| FrError::InvalidInput("The cached attachment is not available.".into()))?;
    let cloud = CloudPath::parse(&format!("/{name}"))?;
    // LocalFsBackend::stat reads the whole file to compute its ETag.
    let metadata = fs::metadata(&path)?;
    if !metadata.is_file() {
        return Err(invalid("The cached attachment is not a regular file."));
    }
    if metadata.len() > MAX_CACHE_BYTES as u64 {
        return Err(FrError::InvalidInput(
            "The attachment is too large to preview here.".into(),
        ));
    }
    Ok((path, cloud))
}

fn kind_label(kind: DocumentKind) -> &'static str {
    match kind {
        DocumentKind::Invoice => "Invoice",
        DocumentKind::CreditNote => "Credit note",
        DocumentKind::Reminder => "Reminder",
        DocumentKind::Cancellation => "Cancellation",
        DocumentKind::Quotation => "Quotation",
        DocumentKind::DeliveryNote => "Delivery note",
        DocumentKind::OrderConfirmation => "Order confirmation",
        DocumentKind::Other => "Other document",
    }
}

fn supported_attachments(attachments: &[Attachment]) -> Vec<&Attachment> {
    attachments.iter().filter(|a| a.is_document()).collect()
}

/// Returns Ok(true) when the inspected document should be promoted, Ok(false)
/// when it is unrelated, and Err(()) when classification failed transiently.
fn should_promote(
    fields: &InvoiceFields,
    subject: &str,
    sender: &str,
    body: &str,
    document_text: &str,
    scope: &str,
) -> std::result::Result<bool, ()> {
    let local_invoice = fields.scanned
        || fields.incomplete_text
        || fields.structured
        || (fields.kind == DocumentKind::Invoice
            && (fields.invoice_number.is_some() || fields.gross_cents.is_some()));
    if local_invoice {
        return Ok(true);
    }
    let financial_clue = fields.invoice_number.is_some()
        || fields.gross_cents.is_some()
        || fields.iban.is_some()
        || fields.recipient.is_some();
    if !financial_clue {
        return Ok(false);
    }
    let state = jev::state_text(fields, subject, sender, body, document_text);
    let Some(result) = super::classify_with_consent(scope, |key| jev::classify(&state, key)) else {
        return Ok(financial_clue && (fields.gross_cents.is_some() || fields.iban.is_some()));
    };
    let verdict = result.map_err(|_| ())?;
    Ok(verdict.kind == DocumentKind::Invoice && verdict.probability >= 0.8)
}

fn choose_attachment<'a>(
    attachments: &'a [Attachment],
    preferred_id: Option<&str>,
) -> Option<&'a Attachment> {
    preferred_id
        .and_then(|id| attachments.iter().find(|a| a.id == id && a.is_document()))
        .or_else(|| best_attachment(attachments))
}

pub(super) fn best_attachment(attachments: &[Attachment]) -> Option<&Attachment> {
    attachments
        .iter()
        .filter(|a| a.is_document())
        .max_by_key(|a| invoice_term(&a.name))
}

fn attachment_cache_dir() -> Result<PathBuf> {
    let dir = FinanceLedger::default_db_path()?
        .parent()
        .map(|p| p.join("invoice_attachments"))
        .unwrap_or_else(|| PathBuf::from("invoice_attachments"));
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn save_original(dir: &Path, id: &str, name: &str, data: &[u8]) -> Result<PathBuf> {
    let (stem, ext) = name
        .rsplit_once('.')
        .ok_or_else(|| invalid("Unsupported attachment."))?;
    let ext = ext.to_ascii_lowercase();
    if !matches!(ext.as_str(), "pdf" | "xml")
        || !id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    {
        return Err(invalid("Unsupported attachment."));
    }
    let safe: String = stem
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .take(80)
        .collect();
    let file = format!("{id}_{safe}.{ext}");
    let root = std::fs::canonicalize(dir)?;
    let existing = root.join(&file);
    if existing.exists() {
        return Ok(existing);
    }
    let cloud = CloudPath::parse(&format!("/{file}"))?;
    block_on(LocalFsBackend::new(&root).create_new(&cloud, Bytes::copy_from_slice(data)))?;
    Ok(existing)
}

fn history(db: &Connection, scope: &str, mailbox: &str) -> decision::History {
    let mut history = decision::History::default();
    // Ledger entries provide duplicate keys only, never supplier/IBAN trust.
    if let Ok(mut stmt) = db.prepare(
        "SELECT invoice_identity FROM finance_entries
         WHERE account_scope=?1 AND kind='invoice' AND invoice_identity IS NOT NULL",
    ) && let Ok(rows) = stmt.query_map([scope], |r| r.get::<_, String>(0))
    {
        for identity in rows.flatten() {
            history.invoice_keys.insert(identity);
        }
    }
    // Only explicitly accepted invoices in the active mailbox establish supplier
    // and bank-account trust, in deterministic date order.
    if let Ok(mut stmt) = db.prepare(
        "SELECT c.sender,c.analysis_json,c.fingerprint FROM finance_candidates c
         JOIN finance_mail_labels l ON l.candidate=c.id AND l.kind='accepted' AND l.invoice=1
         JOIN finance_entries e ON e.id=c.entry_id AND e.account_scope=c.scope AND e.kind='invoice'
         WHERE c.scope=?1 AND c.mailbox=?2 ORDER BY c.received ASC,c.id",
    ) && let Ok(rows) = stmt.query_map(params![scope, mailbox], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, Option<String>>(1)?,
            r.get::<_, Option<String>>(2)?,
        ))
    }) {
        for row in rows.flatten() {
            let vendor_key = decision::normalize_key(&row.0);
            if !vendor_key.is_empty() {
                history.vendors.insert(vendor_key.clone());
            }
            if let Some(fp) = row.2 {
                history.fingerprints.insert(fp);
            }
            let Some(analysis) = row
                .1
                .as_deref()
                .and_then(|raw| serde_json::from_str::<StoredAnalysis>(raw).ok())
            else {
                continue;
            };
            if let Some(vendor) = &analysis.fields.vendor {
                let key = decision::normalize_key(vendor);
                if !key.is_empty() {
                    history.vendors.insert(key.clone());
                    if let Some(iban) = &analysis.fields.iban {
                        let compact: String = iban.chars().filter(|c| !c.is_whitespace()).collect();
                        history.vendor_ibans.insert(key, compact);
                    }
                }
            }
            if let Some(key) = decision::invoice_key(
                analysis.fields.vendor.as_deref(),
                analysis.fields.invoice_number.as_deref(),
            ) {
                history.invoice_keys.insert(key.clone());
                if let (Some(amount), Some(currency)) = (
                    analysis.fields.gross_cents,
                    analysis.fields.currency.as_deref(),
                ) {
                    history
                        .fingerprints
                        .insert(format!("{key}\0{amount}\0{currency}"));
                }
            }
        }
    }
    if let Ok(mut stmt) = db.prepare(
        "SELECT fingerprint FROM finance_candidates WHERE scope=?1 AND mailbox=?2 AND fingerprint IS NOT NULL",
    ) && let Ok(rows) = stmt.query_map(params![scope, mailbox], |r| r.get::<_, String>(0))
    {
        for fp in rows.flatten() {
            history.fingerprints.insert(fp);
        }
    }
    history
}

fn pending_entry_request(item: &Pending, fields: &InvoiceFields) -> UpsertFinanceEntryRequest {
    let invoice_number = fields.invoice_number.as_deref().unwrap_or("unknown");
    let description = format!(
        "Invoice {invoice_number} · Auto-verified from {} · {}",
        item.subject.chars().take(100).collect::<String>(),
        item.received.chars().take(10).collect::<String>()
    );
    let vendor = fields
        .vendor
        .clone()
        .unwrap_or_else(|| document::clean_vendor(&item.sender));
    let date = fields
        .issue_date
        .clone()
        .or_else(|| {
            let received = item.received.chars().take(10).collect::<String>();
            chrono::NaiveDate::parse_from_str(&received, "%Y-%m-%d")
                .ok()
                .map(|_| received)
        })
        .unwrap_or_else(|| Utc::now().format("%Y-%m-%d").to_string());
    UpsertFinanceEntryRequest {
        id: None,
        kind: FinanceEntryKind::Invoice,
        vendor,
        description: description.chars().take(2000).collect(),
        category: "General".into(),
        amount_cents: fields.payable_cents().unwrap_or_default(),
        currency: fields.currency.clone().unwrap_or_else(|| "EUR".into()),
        entry_date: date,
        status: FinanceEntryStatus::Pending,
        cloud_file_path: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_invoice_pdf_over_other_attachments() {
        let files = vec![
            Attachment {
                id: "1".into(),
                name: "logo.png".into(),
                content_type: "image/png".into(),
            },
            Attachment {
                id: "2".into(),
                name: "Rechnung_2026.pdf".into(),
                content_type: "application/pdf".into(),
            },
            Attachment {
                id: "3".into(),
                name: "terms.txt".into(),
                content_type: "text/plain".into(),
            },
        ];
        assert_eq!(best_attachment(&files).unwrap().id, "2");
        assert!(best_attachment(&[]).is_none());
    }

    #[test]
    fn analysis_uses_attachment_identified_by_recall() {
        let files = vec![
            Attachment {
                id: "cover".into(),
                name: "invoice.pdf".into(),
                content_type: "application/pdf".into(),
            },
            Attachment {
                id: "invoice".into(),
                name: "z.pdf".into(),
                content_type: "application/pdf".into(),
            },
        ];
        // Without a preferred ID, the invoice-worded first attachment wins.
        assert_eq!(best_attachment(&files).unwrap().id, "cover");
        // Recall's preferred ID must override that choice and select the later attachment.
        assert_eq!(
            choose_attachment(&files, Some("invoice")).unwrap().id,
            "invoice"
        );
        assert_eq!(
            choose_attachment(&files, Some("missing")).unwrap().id,
            "cover"
        );
    }

    #[test]
    fn recall_inspects_every_supported_attachment_and_body_clues() {
        let files = vec![
            Attachment {
                id: "1".into(),
                name: "cover.pdf".into(),
                content_type: "application/pdf".into(),
            },
            Attachment {
                id: "2".into(),
                name: "beleg.pdf".into(),
                content_type: "application/pdf".into(),
            },
            Attachment {
                id: "3".into(),
                name: "logo.png".into(),
                content_type: "image/png".into(),
            },
        ];
        let supported = supported_attachments(&files);
        assert_eq!(supported.len(), 2);
        assert_eq!(supported[0].id, "1");
        assert_eq!(supported[1].id, "2");

        let body_fields = document::from_email(
            "Bitte zahlen Sie 238,00 ? bis 15.12.2026 an IBAN DE89 3704 0044 0532 0130 00.",
            "sales@example.org",
            "Unterlagen",
        )
        .0;
        assert!(
            should_promote(
                &body_fields,
                "Unterlagen",
                "sales@example.org",
                "",
                "",
                "test-scope"
            )
            .unwrap()
        );
    }

    #[test]
    fn newest_accepted_iban_is_trusted_for_the_supplier() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = FinanceLedger::open(dir.path().join("finance.sqlite")).unwrap();
        let old_iban = "DE89370400440532013000";
        let new_iban = "DE02120300000000202051";
        {
            let db = ledger.conn.lock().unwrap();
            for (id, received, iban) in [
                ("c-old", "2025-01-01", old_iban),
                ("c-new", "2026-01-01", new_iban),
            ] {
                let analysis = StoredAnalysis {
                    score: 100,
                    checks: Vec::new(),
                    summary: "Accepted".into(),
                    auto_add: false,
                    fields: InvoiceFields {
                        vendor: Some("Example GmbH".into()),
                        invoice_number: Some(format!("RE-{id}")),
                        iban: Some(iban.into()),
                        ..Default::default()
                    },
                };
                let json = serde_json::to_string(&analysis).unwrap();
                db.execute(
                    "INSERT INTO finance_entries
                     (id,account_scope,kind,vendor,description,category,amount_cents,currency,
                      entry_date,status,created_at,updated_at)
                     VALUES (?1,'a','invoice','Example GmbH','','General',23800,'EUR',?2,'pending',?2,?2)",
                    params![id,received],
                ).unwrap();
                db.execute(
                    "INSERT INTO finance_candidates
                     (id,scope,mailbox,message_id,sender,subject,received,reason,analysis_json,entry_id,decision)
                     VALUES (?1,'a','box',?1,'Example GmbH','Rechnung',?2,'Attachment',?3,?1,'entry')",
                    params![id, received, json],
                )
                .unwrap();
                db.execute(
                    "INSERT INTO finance_mail_labels(candidate,invoice,kind) VALUES (?1,1,'accepted')",
                    [id],
                )
                .unwrap();
            }
        }
        let history = {
            let db = ledger.conn.lock().unwrap();
            history(&db, "a", "box")
        };
        assert_eq!(
            history
                .vendor_ibans
                .get(&decision::normalize_key("Example GmbH"))
                .map(String::as_str),
            Some(new_iban)
        );
        let mut base = decision::History::default();
        base.vendors.insert(decision::normalize_key("Example GmbH"));
        base.vendor_ibans
            .insert(decision::normalize_key("Example GmbH"), new_iban.into());
        let mut fields = InvoiceFields {
            invoice_number: Some("RE-3".into()),
            vendor: Some("Example GmbH".into()),
            recipient: Some("FördeRacer".into()),
            net_cents: Some(20000),
            vat_cents: Some(3800),
            gross_cents: Some(23800),
            currency: Some("EUR".into()),
            due_date: Some("2026-12-15".into()),
            iban: Some(new_iban.into()),
            kind: document::DocumentKind::Invoice,
            structured: true,
            ..Default::default()
        };
        assert!(decision::assess(&fields, &base).auto_add);
        fields.iban = Some(old_iban.into());
        assert!(!decision::assess(&fields, &base).auto_add);
        ledger.delete_entry("a", "c-new").unwrap();
        ledger.delete_entry("a", "c-old").unwrap();
        let after = super::history(&ledger.conn.lock().unwrap(), "a", "box");
        assert!(after.vendors.is_empty() && after.vendor_ibans.is_empty());
    }

    #[test]
    fn migration_handles_canonical_windows_cache_paths_and_retries_copy_failure() {
        let dir = tempfile::tempdir().unwrap();
        let legacy_dir = dir.path().join("legacy");
        let legacy_data = legacy_dir.join("data");
        let legacy_cache = legacy_data.join("invoice_attachments");
        let canonical_data = dir.path().join("canonical");
        let canonical_db = canonical_data.join("finance.sqlite");
        std::fs::create_dir_all(&legacy_cache).unwrap();
        let stored =
            save_original(&legacy_cache, "c1", "invoice.pdf", b"%PDF-1.4 invoice").unwrap();
        let legacy_db = legacy_data.join("finance.sqlite");
        let conn = rusqlite::Connection::open(&legacy_db).unwrap();
        conn.execute_batch(
            "CREATE TABLE finance_candidates (id TEXT PRIMARY KEY, attachment_path TEXT);",
        )
        .unwrap();
        conn.execute(
            "INSERT INTO finance_candidates VALUES ('c1', ?1)",
            [stored.to_string_lossy().as_ref()],
        )
        .unwrap();
        drop(conn);
        // Remove the original so the first migration fails before publishing the DB.
        std::fs::remove_file(&stored).unwrap();
        assert!(FinanceLedger::migrate_legacy_from(&legacy_db, &canonical_db).is_err());
        assert!(!canonical_db.exists());
        std::fs::write(&stored, b"%PDF-1.4 invoice").unwrap();
        FinanceLedger::migrate_legacy_from(&legacy_db, &canonical_db).unwrap();
        let conn = rusqlite::Connection::open(&canonical_db).unwrap();
        let path: String = conn
            .query_row("SELECT attachment_path FROM finance_candidates", [], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(path.contains("invoice_attachments"));
        assert_eq!(
            read_in_cache(&canonical_data.join("invoice_attachments"), &path).unwrap(),
            b"%PDF-1.4 invoice"
        );
    }

    #[test]
    fn recall_continues_past_a_failing_attachment_to_a_later_invoice() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = FinanceLedger::open(dir.path().join("finance.sqlite")).unwrap();
        let attachments: Vec<Attachment> = (0..7)
            .map(|i| Attachment {
                id: format!("att-{i}"),
                name: format!("doc-{i}.pdf"),
                content_type: "application/pdf".into(),
            })
            .collect();
        let item = Staged {
            id: "s1".into(),
            mailbox: "box".into(),
            message_id: "m1".into(),
            sender: "vendor@example.org".into(),
            subject: "Unterlagen".into(),
            received: "2026-01-01".into(),
            body: String::new(),
            attachments_json: serde_json::to_string(&attachments).unwrap(),
        };
        let invoice = b"Rechnungsadresse: F\xF6rdeRacer
Rechnungsnummer: RE-77
Gesamtbetrag: 119.00 EUR";
        ledger
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO finance_mail_staging (id,scope,mailbox,message_id,sender,subject,received,attachments_json)
                 VALUES ('s1','a','box','m1','vendor@example.org','Unterlagen','2026-01-01',?1)",
                [serde_json::to_string(&attachments).unwrap()],
            )
            .unwrap();
        let promoted = ledger.recall_one("a", item, dir.path(), |id| {
            if id == "att-6" {
                Ok(invoice.to_vec())
            } else {
                Err(exchange::NETWORK)
            }
        });
        assert!(promoted);
        assert_eq!(ledger.mail_review("a").unwrap().candidates.len(), 1);
        let (done, next_try): (i64, Option<i64>) = ledger
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT done,next_try FROM finance_mail_staging WHERE id='s1'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap();
        assert_eq!(done, 0);
        assert!(next_try.is_some());
    }

    #[test]
    fn unreadable_and_unavailable_files_surface_once_with_available_preview() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = FinanceLedger::open(":memory:").unwrap();
        let files = ["scan.pdf", "lost.pdf", "blank.xml"].map(|name| Attachment {
            id: name.into(),
            name: name.into(),
            content_type: String::new(),
        });
        {
            let db = ledger.conn.lock().unwrap();
            db.execute(
                "INSERT INTO finance_mail_staging
                (id,scope,mailbox,message_id,sender,subject,received,attachments_json,done)
                VALUES ('s','a','box','m','vendor','Documents','2026',?1,1)",
                [serde_json::to_string(&files).unwrap()],
            )
            .unwrap();
            db.execute(
                "DELETE FROM finance_meta WHERE key='unreadable_attachments_v1'",
                [],
            )
            .unwrap();
            initialize(&db).unwrap();
        }
        let item = ledger
            .staged_candidates("a", "box", 1)
            .unwrap()
            .pop()
            .unwrap();
        let pdf = b"%PDF-1.4\n%%EOF";
        assert!(ledger.recall_one("a", item, dir.path(), |id| match id {
            "scan.pdf" => Ok(pdf.to_vec()),
            "blank.xml" => Ok(Vec::new()),
            _ => Err("Permanently unavailable"),
        }));
        let review = ledger.mail_review("a").unwrap();
        assert_eq!(review.candidates.len(), 3);
        for candidate in review.candidates {
            assert_eq!(candidate.checks[0].status, CheckStatus::Warning);
            match candidate.attachment_name.as_deref().unwrap() {
                "scan.pdf" => assert_eq!(
                    read_in_cache(dir.path(), candidate.attachment_path.as_deref().unwrap())
                        .unwrap(),
                    pdf
                ),
                "lost.pdf" => assert!(candidate.attachment_path.is_none()),
                _ => assert!(candidate.fields.unwrap().scanned),
            }
        }
        initialize(&ledger.conn.lock().unwrap()).unwrap();
        assert!(ledger.staged_candidates("a", "box", 1).unwrap().is_empty());
        assert!(ledger.pending_candidates("a", "box", 5).unwrap().is_empty());
    }

    #[test]
    fn download_errors_retry_only_when_transient() {
        let ledger = FinanceLedger::open(":memory:").unwrap();
        ledger.conn.lock().unwrap().execute_batch(
            "INSERT INTO finance_candidates(id,scope,mailbox,message_id,sender,subject,received,reason)
             VALUES ('first','a','box','message','vendor','Invoice','2026','subject')"
        ).unwrap();
        let pending = || ledger.pending_candidates("a", "box", 5).unwrap();
        let item = pending().pop().unwrap();
        ledger.download_failed("a", &item, exchange::NETWORK);
        assert!(pending().is_empty());
        ledger
            .conn
            .lock()
            .unwrap()
            .execute_batch("UPDATE finance_candidates SET analysis_next_try=unixepoch()-1")
            .unwrap();
        assert_eq!(pending().len(), 1);
        ledger.download_failed("a", &item, "File no longer available");
        assert!(pending().is_empty());
        assert_eq!(ledger.mail_review("a").unwrap().candidates.len(), 1);
    }

    #[test]
    fn auth_pause_stops_background_workers() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = FinanceLedger::open(dir.path().join("finance.sqlite")).unwrap();
        ledger
            .conn
            .lock()
            .unwrap()
            .execute(
                "INSERT INTO finance_mail (scope,server,username,cursor,more,next_check,problem)
                 VALUES ('a','https://mail.example.org','team','',0,-1,'paused')",
                [],
            )
            .unwrap();
        assert!(ledger.login_for("a").unwrap().is_none());
    }

    #[test]
    fn worker_queries_only_return_the_active_mailbox() {
        let dir = tempfile::tempdir().unwrap();
        let ledger = FinanceLedger::open(dir.path().join("finance.sqlite")).unwrap();
        let db = ledger.conn.lock().unwrap();
        for (mailbox, msg) in [("box-a", "m1"), ("box-b", "m2")] {
            db.execute(
                "INSERT INTO finance_candidates (id,scope,mailbox,message_id,sender,subject,received,reason,analysis_state)
                 VALUES (?1,'scope',?2,?3,'s','Invoice','2026-01-01','Invoice wording in the subject',NULL)",
                params![format!("c-{msg}"), mailbox, msg],
            )
            .unwrap();
            db.execute(
                "INSERT INTO finance_mail_staging (id,scope,mailbox,message_id,sender,subject,received,attachments_json)
                 VALUES (?1,'scope',?2,?3,'s','Hello','2026-01-01','[]')",
                params![format!("s-{msg}"), mailbox, msg],
            )
            .unwrap();
        }
        drop(db);
        let pending = ledger.pending_candidates("scope", "box-a", 10).unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].id, "c-m1");
        let staged = ledger.staged_candidates("scope", "box-b", 10).unwrap();
        assert_eq!(staged.len(), 1);
        assert_eq!(staged[0].id, "s-m2");
    }

    #[test]
    fn cached_attachment_preview_rejects_paths_outside_cache() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("invoice_attachments");
        fs::create_dir_all(&root).unwrap();
        let inside = root.join("invoice.pdf");
        fs::write(&inside, b"%PDF-1.4 sample").unwrap();
        let outside = dir.path().join("secret.txt");
        fs::write(&outside, b"private").unwrap();
        assert_eq!(
            read_in_cache(&root, inside.to_str().unwrap()).unwrap(),
            b"%PDF-1.4 sample"
        );
        assert!(read_in_cache(&root, outside.to_str().unwrap()).is_err());
        let directory = root.join("directory.pdf");
        fs::create_dir(&directory).unwrap();
        assert!(validated_cache_file(&root, directory.to_str().unwrap()).is_err());
        let large = root.join("large.pdf");
        fs::File::create(&large)
            .unwrap()
            .set_len(MAX_CACHE_BYTES as u64 + 1)
            .unwrap();
        assert!(validated_cache_file(&root, large.to_str().unwrap()).is_err());
        let unsafe_file = root.join("Invoice.pdf.exe");
        fs::write(&unsafe_file, b"example").unwrap();
        assert!(validated_cache_file(&root, unsafe_file.to_str().unwrap()).is_err());
        assert!(save_original(&root, "c1", "Invoice.pdf.exe", b"sample").is_err());
        let long_name = format!("{}.exe.PDF", "a".repeat(76));
        let path = save_original(&root, "c2", &long_name, b"%PDF-1.4").unwrap();
        assert_eq!(path.extension().unwrap(), "pdf");
        let disguised = Attachment {
            id: "x".into(),
            name: "Invoice.exe".into(),
            content_type: "application/pdf".into(),
        };
        assert!(choose_attachment(&[disguised], Some("x")).is_none());
    }

    #[test]
    fn builds_pending_entry_from_extracted_fields() {
        let item = Pending {
            id: "c1".into(),
            mailbox: "box".into(),
            message_id: String::new(),
            attachment_id: None,
            sender: "billing@example.org".into(),
            subject: "Ihre Rechnung".into(),
            received: "2026-12-01T10:00:00Z".into(),
            body: String::new(),
            attachments_json: String::new(),
        };
        let fields = InvoiceFields {
            invoice_number: Some("RE-99".into()),
            vendor: Some("Example GmbH".into()),
            gross_cents: Some(11900),
            prepaid_cents: Some(10000),
            due_payable_cents: Some(1900),
            currency: Some("EUR".into()),
            issue_date: Some("2026-11-28".into()),
            ..Default::default()
        };
        let req = pending_entry_request(&item, &fields);
        assert_eq!(req.vendor, "Example GmbH");
        assert_eq!(req.amount_cents, 1900);
        assert_eq!(req.entry_date, "2026-11-28");
        assert_eq!(req.status, FinanceEntryStatus::Pending);
        assert!(req.description.contains("RE-99"));
    }
}
