use super::*;
use crate::FinanceEntryStatus;
use exchange::Page;

fn login() -> MailLogin {
    MailLogin {
        server: "https://mail.example.org".into(),
        username: "team".into(),
        password: "dummy".into(),
    }
}

fn page() -> Page {
    Page {
        cursor: "checkpoint".into(),
        more: true,
        messages: vec![
            Message {
                id: "one".into(),
                subject: "Ihre Rechnung Nr. 815".into(),
                ..Default::default()
            },
            Message {
                id: "two".into(),
                attachments: vec![Attachment {
                    id: "att-1".into(),
                    name: "Invoice_2026-04.pdf".into(),
                    content_type: "application/pdf".into(),
                }],
                ..Default::default()
            },
            Message {
                id: "three".into(),
                body: "Anbei die XRechnung.".into(),
                ..Default::default()
            },
            Message {
                id: "four".into(),
                subject: "Einladung".into(),
                attachments: vec![Attachment {
                    id: "att-2".into(),
                    name: "event.pdf".into(),
                    content_type: "application/pdf".into(),
                }],
                ..Default::default()
            },
        ],
    }
}

#[test]
fn detects_invoice_signals_without_flagging_every_attachment() {
    for text in [
        "Invoice #921",
        "Rechnung2026",
        "RECHNUNGSNR. 1000",
        "E-Rechnung",
        "XRechnung.xml",
        "Schlussrechnung",
    ] {
        assert!(invoice_term(text), "{text}");
    }
    for text in [
        "Rechnungsadresse",
        "Berechnung",
        "Einladung 2027",
        "Quote.pdf",
    ] {
        assert!(!invoice_term(text), "{text}");
    }
}

#[test]
fn recall_net_stages_neutral_messages_with_documents_or_financial_clues() {
    let neutral = Message {
        id: "neutral".into(),
        subject: "Hallo".into(),
        body: "Anbei unsere Unterlagen.".into(),
        attachments: vec![Attachment {
            id: "a1".into(),
            name: "scan.pdf".into(),
            content_type: "application/pdf".into(),
        }],
        ..Default::default()
    };
    assert!(neutral.reason().is_none());
    assert!(neutral.needs_content_check());
    let body_only = Message {
        body: "Bitte überweisen Sie 123,45 € bis zum 10.01.2027.".into(),
        ..Default::default()
    };
    assert!(body_only.needs_content_check());
    let noise = Message {
        body: "Lunch tomorrow at 12?".into(),
        ..Default::default()
    };
    assert!(!noise.needs_content_check());
}

#[test]
fn checkpoint_and_review_survive_restart_and_replay() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("finance.sqlite");
    let ledger = FinanceLedger::open(&path).unwrap();
    assert!(ledger.connection("a", true).unwrap().is_none());
    ledger.save_page("a", &login(), page(), false).unwrap();
    let review = ledger.mail_review("a").unwrap();
    assert_eq!(review.candidates.len(), 3);
    assert!(ledger.list_entries("a").unwrap().is_empty());
    assert!(ledger.mail_review("b").unwrap().candidates.is_empty());
    let id = review.candidates[0].id.clone();
    assert!(
        ledger
            .mail_action("b", MailAction::Dismiss(id.clone()))
            .is_err()
    );
    ledger.mail_action("a", MailAction::Dismiss(id)).unwrap();
    drop(ledger);
    let ledger = FinanceLedger::open(path).unwrap();
    assert_eq!(
        ledger.connection("a", true).unwrap().unwrap().1,
        "checkpoint"
    );
    ledger
        .save_page(
            "a",
            &login(),
            Page {
                more: false,
                ..page()
            },
            false,
        )
        .unwrap();
    assert!(ledger.connection("a", true).unwrap().is_none());
    assert_eq!(ledger.mail_review("a").unwrap().candidates.len(), 2);
}

#[test]
fn accepting_requires_a_valid_new_invoice_and_is_atomic() {
    let ledger = FinanceLedger::open(":memory:").unwrap();
    ledger.save_page("a", &login(), page(), false).unwrap();
    let id = &ledger.mail_review("a").unwrap().candidates[0].id;
    ledger
        .conn
        .lock()
        .unwrap()
        .execute(
            "UPDATE finance_candidates SET analysis_state='done' WHERE id=?1",
            [id],
        )
        .unwrap();
    let mut input = UpsertFinanceEntryRequest {
        id: None,
        kind: FinanceEntryKind::Invoice,
        vendor: "".into(),
        description: "".into(),
        category: "Parts".into(),
        amount_cents: 1290,
        currency: "EUR".into(),
        entry_date: "2026-03-01".into(),
        status: FinanceEntryStatus::Pending,
        cloud_file_path: None,
    };
    assert!(ledger.accept_invoice("a", id, input.clone()).is_err());
    input.vendor = "Vendor".into();
    assert!(ledger.accept_invoice("b", id, input.clone()).is_err());
    ledger.conn.lock().unwrap().execute_batch("CREATE TRIGGER fail_insert BEFORE INSERT ON finance_entries BEGIN SELECT RAISE(ABORT, 'simulate failed save'); END;").unwrap();
    assert!(ledger.accept_invoice("a", id, input.clone()).is_err());
    ledger
        .conn
        .lock()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_insert")
        .unwrap();
    assert_eq!(ledger.mail_review("a").unwrap().candidates.len(), 3);
    assert!(
        ledger
            .mail_review("a")
            .unwrap()
            .candidates
            .iter()
            .all(|c| c.label == InvoiceLabel::Unsorted)
    );
    ledger.accept_invoice("a", id, input.clone()).unwrap();
    assert!(ledger.accept_invoice("a", id, input).is_err());
    assert_eq!(ledger.list_entries("a").unwrap().len(), 1);
    assert_eq!(ledger.mail_review("a").unwrap().candidates.len(), 2);
}

#[test]
fn manual_and_legacy_invoices_block_duplicate_mail_saves_atomically() {
    let key = decision::invoice_key(Some("Example GmbH"), Some("RE-101")).unwrap();
    for text in [
        "Invoice RE-101",
        "Rechnung Nr. RE-101",
        "Rechnungsnummer: RE101",
        "Invoice #RE-101 · Parts",
        "RE-101",
    ] {
        assert_eq!(
            description_identity("Example GmbH", text).as_ref(),
            Some(&key),
            "{text}"
        );
    }
    assert_eq!(description_identity("Example GmbH", "Parts for 2026"), None);
    for legacy in [false, true] {
        let ledger = FinanceLedger::open(":memory:").unwrap();
        ledger.save_page("a", &login(), page(), false).unwrap();
        let id = ledger.mail_review("a").unwrap().candidates[0].id.clone();
        ledger.conn.lock().unwrap().execute(
            "UPDATE finance_candidates SET analysis_state='done',invoice_identity=?2 WHERE id=?1",
            params![id,key],
        ).unwrap();
        let mut input = UpsertFinanceEntryRequest {
            id: None,
            kind: FinanceEntryKind::Invoice,
            vendor: "Example GmbH".into(),
            description: "Invoice RE-101".into(),
            category: "General".into(),
            amount_cents: 11900,
            currency: "EUR".into(),
            entry_date: "2026-01-01".into(),
            status: FinanceEntryStatus::Pending,
            cloud_file_path: None,
        };
        let entry = ledger.upsert_entry("a", input.clone()).unwrap();
        ledger.upsert_entry("b", input.clone()).unwrap();
        if legacy {
            ledger
                .conn
                .lock()
                .unwrap()
                .execute(
                    "UPDATE finance_entries SET invoice_identity=NULL WHERE id=?1",
                    [&entry.id],
                )
                .unwrap();
        }
        assert!(
            ledger_invoice_keys(&ledger.conn.lock().unwrap(), "a", None)
                .unwrap()
                .contains(&key)
        );
        assert!(ledger.upsert_entry("a", input.clone()).is_err());
        input.description = "Forwarded documents".into();
        assert!(ledger.accept_invoice("a", &id, input.clone()).is_err());
        assert!(
            ledger
                .save_entry("a", input.clone(), Some((&id, true)))
                .is_err()
        );
        assert_eq!(ledger.list_entries("a").unwrap().len(), 1);
        assert!(
            ledger
                .mail_review("a")
                .unwrap()
                .candidates
                .iter()
                .any(|c| c.id == id && c.label == InvoiceLabel::Unsorted)
        );
        let mut edit = input.clone();
        edit.id = Some(entry.id);
        edit.description = "Invoice RE-101".into();
        ledger.upsert_entry("a", edit.clone()).unwrap();
        edit.description = "Invoice RE-102".into();
        ledger.upsert_entry("a", edit).unwrap();
        ledger.accept_invoice("a", &id, input).unwrap();
        assert_eq!(ledger.list_entries("a").unwrap().len(), 2);
    }
}

#[test]
fn manual_acceptance_uses_stored_invoice_identity_not_subject_text() {
    let ledger = FinanceLedger::open(":memory:").unwrap();
    let mut batch = page();
    batch.messages = (0..2)
        .map(|i| Message {
            id: format!("neutral-{i}"),
            subject: if i == 0 {
                "Unterlagen".into()
            } else {
                "Fwd: Unterlagen".into()
            },
            body: "Anbei die Rechnung.".into(),
            ..Default::default()
        })
        .collect();
    ledger.save_page("a", &login(), batch, false).unwrap();
    let review = ledger.mail_review("a").unwrap();
    assert_eq!(review.candidates.len(), 2);
    // Before analysis, saving via the review path is blocked.
    let input = UpsertFinanceEntryRequest {
        id: None,
        kind: FinanceEntryKind::Invoice,
        vendor: "Example GmbH".into(),
        description: "Unterlagen".into(),
        category: "General".into(),
        amount_cents: 11900,
        currency: "EUR".into(),
        entry_date: "2026-01-01".into(),
        status: FinanceEntryStatus::Pending,
        cloud_file_path: None,
    };
    assert!(
        ledger
            .accept_invoice("a", &review.candidates[0].id, input.clone())
            .is_err()
    );

    // Both messages are analyzed as the same supplier + invoice number.
    for candidate in &review.candidates {
        ledger.store_analysis(
            "a",
            &candidate.id,
            super::analysis::AnalysisRecord {
                state: "done",
                analysis: &super::StoredAnalysis {
                    score: 90,
                    checks: Vec::new(),
                    summary: "Review required".into(),
                    auto_add: false,
                    fields: InvoiceFields {
                        invoice_number: Some("RE-99".into()),
                        vendor: Some("Example GmbH".into()),
                        gross_cents: Some(11900),
                        currency: Some("EUR".into()),
                        kind: crate::mail::document::DocumentKind::Invoice,
                        ..Default::default()
                    },
                },
                fingerprint: None,
                attachment_path: None,
                attachment_name: None,
            },
        );
    }
    ledger
        .accept_invoice("a", &review.candidates[0].id, input.clone())
        .unwrap();
    assert!(
        ledger
            .accept_invoice("a", &review.candidates[1].id, input)
            .is_err()
    );
    assert_eq!(ledger.list_entries("a").unwrap().len(), 1);
}

#[test]
fn labeling_is_reversible_scoped_and_independent_of_ledger_approval() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("finance.sqlite");
    let ledger = FinanceLedger::open(&path).unwrap();
    ledger.save_page("a", &login(), page(), false).unwrap();
    let review = ledger.mail_review("a").unwrap();
    let first = &review.candidates[0];
    assert!(first.reason.starts_with(review::ATTACHMENT_PREFIX));
    assert!(review.candidates[1].subject.contains("Rechnung"));
    let change = |label| MailAction::Label {
        id: first.id.clone(),
        label,
    };
    assert!(
        ledger
            .mail_action("b", change(InvoiceLabel::Invoice))
            .is_err()
    );
    ledger
        .mail_action("a", change(InvoiceLabel::Invoice))
        .unwrap();
    assert!(ledger.list_entries("a").unwrap().is_empty());
    drop(ledger);
    let ledger = FinanceLedger::open(path).unwrap();
    ledger.save_page("a", &login(), page(), false).unwrap();
    let current = || {
        ledger
            .mail_review("a")
            .unwrap()
            .candidates
            .into_iter()
            .find(|c| c.id == first.id)
            .unwrap()
            .label
    };
    assert_eq!(current(), InvoiceLabel::Invoice);
    ledger
        .mail_action("a", change(InvoiceLabel::Other))
        .unwrap();
    assert_eq!(current(), InvoiceLabel::Other);
    assert!(resolve(&ledger.conn.lock().unwrap(), "a", None, &first.id, "entry").is_err());
    ledger
        .mail_action("a", change(InvoiceLabel::Unsorted))
        .unwrap();
    assert_eq!(current(), InvoiceLabel::Unsorted);
}

#[test]
fn sender_examples_require_consensus_and_never_hide_messages() {
    let ledger = FinanceLedger::open(":memory:").unwrap();
    let batch = || Page {
        messages: (0..5)
            .map(|i| Message {
                id: i.to_string(),
                sender: "sales@example.org".into(),
                subject: format!("Invoice {i}"),
                ..Default::default()
            })
            .collect(),
        ..page()
    };
    ledger.save_page("a", &login(), batch(), false).unwrap();
    let queue = || ledger.mail_review("a").unwrap().candidates;
    let items = queue();
    let mark = |i: usize, label| {
        ledger
            .mail_action(
                "a",
                MailAction::Label {
                    id: items[i].id.clone(),
                    label,
                },
            )
            .unwrap()
    };
    let boosted = || {
        queue()
            .iter()
            .filter(|c| c.reason.contains("invoices marked"))
            .count()
    };
    mark(0, InvoiceLabel::Invoice);
    mark(1, InvoiceLabel::Invoice);
    assert_eq!(boosted(), 0);
    mark(2, InvoiceLabel::Invoice);
    assert_eq!(boosted(), 2);
    let other_login = MailLogin {
        username: "second".into(),
        ..login()
    };
    ledger.save_page("a", &other_login, batch(), false).unwrap();
    // Switching mailboxes scopes the queue to the active mailbox; the first
    // mailbox's sender examples no longer boost this queue.
    assert_eq!(boosted(), 0);
    assert_eq!(queue().len(), 5);
    // Labeling a candidate from the inactive mailbox is rejected.
    assert!(
        ledger
            .mail_action(
                "a",
                MailAction::Label {
                    id: items[2].id.clone(),
                    label: InvoiceLabel::Other,
                },
            )
            .is_err()
    );
    // Switching back restores the original mailbox's queue and labels.
    ledger.save_page("a", &login(), batch(), false).unwrap();
    mark(2, InvoiceLabel::Other);
    mark(0, InvoiceLabel::Other);
    mark(1, InvoiceLabel::Other);
    assert_eq!(boosted(), 0);
    assert_eq!(queue().len(), 5);
}

#[test]
fn manual_acceptance_rejects_the_same_attachment_under_a_different_subject() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = FinanceLedger::open(dir.path().join("finance.sqlite")).unwrap();
    let mut batch = page();
    batch.messages = (0..2)
        .map(|i| Message {
            id: format!("scan-{i}"),
            subject: if i == 0 {
                "Unterlagen".into()
            } else {
                "Fwd: Unterlagen".into()
            },
            body: "Anbei die Rechnung.".into(),
            ..Default::default()
        })
        .collect();
    ledger.save_page("a", &login(), batch, false).unwrap();
    let review = ledger.mail_review("a").unwrap();
    for candidate in &review.candidates {
        ledger.store_analysis(
            "a",
            &candidate.id,
            super::analysis::AnalysisRecord {
                state: "done",
                analysis: &super::StoredAnalysis {
                    score: 40,
                    checks: Vec::new(),
                    summary: "Review required".into(),
                    auto_add: false,
                    fields: InvoiceFields {
                        vendor: Some("Example GmbH".into()),
                        ..Default::default()
                    },
                },
                fingerprint: Some("same-document-fingerprint"),
                attachment_path: None,
                attachment_name: None,
            },
        );
    }
    let input = UpsertFinanceEntryRequest {
        id: None,
        kind: FinanceEntryKind::Invoice,
        vendor: "Example GmbH".into(),
        description: "Unterlagen".into(),
        category: "General".into(),
        amount_cents: 11900,
        currency: "EUR".into(),
        entry_date: "2026-01-01".into(),
        status: FinanceEntryStatus::Pending,
        cloud_file_path: None,
    };
    ledger
        .accept_invoice("a", &review.candidates[0].id, input.clone())
        .unwrap();
    let mut second = input;
    second.description = "Fwd: Unterlagen".into();
    assert!(
        ledger
            .accept_invoice("a", &review.candidates[1].id, second)
            .is_err()
    );
    assert_eq!(ledger.list_entries("a").unwrap().len(), 1);
}

#[test]
fn save_page_preserves_an_active_auth_pause() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = FinanceLedger::open(dir.path().join("finance.sqlite")).unwrap();
    {
        let db = ledger.conn.lock().unwrap();
        db.execute(
            "INSERT INTO finance_mail (scope,server,username,cursor,more,next_check,problem)
             VALUES ('a','https://mail.example.org','team','old',0,-1,'paused')",
            [],
        )
        .unwrap();
    }
    let mut batch = page();
    batch.more = false;
    ledger.save_page("a", &login(), batch, false).unwrap();
    let (next_check, problem): (i64, Option<String>) = ledger
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT next_check,problem FROM finance_mail WHERE scope='a'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(next_check, -1);
    assert!(problem.is_some_and(|p| p.contains("paused")));
}

#[test]
fn transient_scan_error_preserves_pause_and_explicit_check_clears_it() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = FinanceLedger::open(dir.path().join("finance.sqlite")).unwrap();
    {
        let db = ledger.conn.lock().unwrap();
        db.execute(
            "INSERT INTO finance_mail (scope,server,username,cursor,more,next_check,problem)
             VALUES ('a','https://mail.example.org','team','old',0,-1,'paused')",
            [],
        )
        .unwrap();
    }
    // Transient error: keep the existing pause.
    ledger
        .record_scan_error_for_test("a", "Exchange took too long to respond. Try again later.")
        .unwrap();
    let (next, problem): (i64, Option<String>) = ledger
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT next_check,problem FROM finance_mail WHERE scope='a'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!(next, -1);
    assert_eq!(problem.as_deref(), Some("paused"));

    // Successful explicit check starts paused, then clears it.
    ledger.save_page("a", &login(), page(), true).unwrap();
    let (next, problem): (i64, Option<String>) = ledger
        .conn
        .lock()
        .unwrap()
        .query_row(
            "SELECT next_check,problem FROM finance_mail WHERE scope='a'",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert!(next > 0);
    assert!(problem.is_none());
}

#[test]
fn pre_upgrade_candidates_are_deduplicated_by_fingerprint() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.sqlite");
    // Simulate a database created before entry_id existed.
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE finance_entries (
           id TEXT PRIMARY KEY, account_scope TEXT NOT NULL, kind TEXT NOT NULL,
           vendor TEXT NOT NULL, description TEXT NOT NULL, category TEXT NOT NULL,
           amount_cents INTEGER NOT NULL, currency TEXT NOT NULL, entry_date TEXT NOT NULL,
           status TEXT NOT NULL, cloud_file_path TEXT, invoice_identity TEXT,
           created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
         INSERT INTO finance_entries VALUES
           ('e1','a','invoice','Example GmbH','First subject','General',11900,'EUR','2026-01-01','pending',NULL,NULL,'2026-01-01','2026-01-01');
         CREATE TABLE finance_candidates (
           id TEXT PRIMARY KEY, scope TEXT NOT NULL, mailbox TEXT NOT NULL,
           message_id TEXT NOT NULL, sender TEXT NOT NULL, subject TEXT NOT NULL,
           received TEXT NOT NULL, reason TEXT NOT NULL, decision TEXT,
           analysis_state TEXT, analysis_json TEXT, attachment_id TEXT,
           attachment_name TEXT, attachment_path TEXT, fingerprint TEXT,
           body TEXT, attachments_json TEXT, auto_added INTEGER NOT NULL DEFAULT 0,
           invoice_identity TEXT);
         INSERT INTO finance_candidates
           (id,scope,mailbox,message_id,sender,subject,received,reason,decision,analysis_state,fingerprint)
         VALUES
           ('c1','a','box','m1','Example GmbH','First subject','2026-01-01','Attachment','auto','done','same-bytes'),
           ('c2','a','box','m2','Example GmbH','Forwarded subject','2026-01-02','Attachment',NULL,'done','same-bytes');",
    )
    .unwrap();
    drop(conn);

    let ledger = FinanceLedger::open(&path).unwrap();
    let input = UpsertFinanceEntryRequest {
        id: None,
        kind: FinanceEntryKind::Invoice,
        vendor: "Example GmbH".into(),
        description: "Forwarded subject".into(),
        category: "General".into(),
        amount_cents: 11900,
        currency: "EUR".into(),
        entry_date: "2026-01-02".into(),
        status: FinanceEntryStatus::Pending,
        cloud_file_path: None,
    };
    assert!(ledger.accept_invoice("a", "c2", input.clone()).is_err());
    // A one-cent correction on the same document must still be caught.
    let mut corrected = input;
    corrected.amount_cents = 11899;
    assert!(ledger.accept_invoice("a", "c2", corrected).is_err());
    assert_eq!(ledger.list_entries("a").unwrap().len(), 1);
}

#[test]
fn review_queue_and_actions_follow_the_active_mailbox() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = FinanceLedger::open(dir.path().join("finance.sqlite")).unwrap();
    let mut batch = page();
    batch.messages = (0..2)
        .map(|i| Message {
            id: format!("msg-{i}"),
            subject: "Rechnung 101".into(),
            ..Default::default()
        })
        .collect();
    let first = MailLogin {
        server: "https://a.example.org".into(),
        username: "team".into(),
        password: String::new(),
    }
    .key("a");
    let second = MailLogin {
        server: "https://b.example.org".into(),
        username: "team".into(),
        password: String::new(),
    }
    .key("a");
    {
        let db = ledger.conn.lock().unwrap();
        for (mailbox, msg) in [(first.as_str(), "msg-0"), (second.as_str(), "msg-1")] {
            db.execute(
                "INSERT INTO finance_candidates (id,scope,mailbox,message_id,sender,subject,received,reason)
                 VALUES (?1,'a',?2,?3,'s','Rechnung 101','2026-01-01','Invoice wording in the subject')",
                params![format!("c-{msg}"), mailbox, msg],
            )
            .unwrap();
        }
        db.execute(
            "INSERT INTO finance_mail (scope,server,username,cursor,more,next_check)
             VALUES ('a','https://a.example.org','team','',0,0)",
            [],
        )
        .unwrap();
    }
    assert_eq!(ledger.mail_review("a").unwrap().candidates.len(), 1);
    // Labeling a candidate from the inactive mailbox must fail.
    assert!(
        ledger
            .mail_action("a", MailAction::Dismiss("c-msg-1".into()),)
            .is_err()
    );
    ledger
        .conn
        .lock()
        .unwrap()
        .execute(
            "UPDATE finance_mail SET server='https://b.example.org' WHERE scope='a'",
            [],
        )
        .unwrap();
    let review = ledger.mail_review("a").unwrap();
    assert_eq!(review.candidates.len(), 1);
    assert_eq!(review.candidates[0].id, "c-msg-1");
    ledger
        .mail_action("a", MailAction::Dismiss("c-msg-1".into()))
        .unwrap();
}

#[test]
fn jev_retry_state_skips_recent_failure_and_allows_later_retry() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = FinanceLedger::open(dir.path().join("finance.sqlite")).unwrap();
    {
        let db = ledger.conn.lock().unwrap();
        db.execute(
            "INSERT INTO finance_candidates
             (id,scope,mailbox,message_id,sender,subject,received,reason,analysis_state,analysis_next_try)
             VALUES ('c1','a','box','m1','s','Rechnung','2026-01-01','Invoice wording','retry',unixepoch()+60)",
            [],
        )
        .unwrap();
    }
    assert!(
        ledger
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM finance_candidates
             WHERE scope='a' AND mailbox='box' AND decision IS NULL
               AND (analysis_state IS NULL OR (analysis_state='retry'
                    AND (analysis_next_try IS NULL OR analysis_next_try <= unixepoch())))",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
            == 0
    );
    ledger
        .conn
        .lock()
        .unwrap()
        .execute(
            "UPDATE finance_candidates SET analysis_next_try=unixepoch()-1 WHERE id='c1'",
            [],
        )
        .unwrap();
    assert!(
        ledger
            .conn
            .lock()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM finance_candidates
             WHERE scope='a' AND mailbox='box' AND decision IS NULL
               AND (analysis_state IS NULL OR (analysis_state='retry'
                    AND (analysis_next_try IS NULL OR analysis_next_try <= unixepoch())))",
                [],
                |r| r.get::<_, i64>(0),
            )
            .unwrap()
            == 1
    );
}

#[test]
fn one_message_with_two_invoice_attachments_creates_two_candidates() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = FinanceLedger::open(dir.path().join("finance.sqlite")).unwrap();
    let mut batch = page();
    batch.messages = vec![Message {
        id: "m-both".into(),
        subject: "Unterlagen".into(),
        attachments: vec![
            Attachment {
                id: "a1".into(),
                name: "Rechnung_1.pdf".into(),
                content_type: "application/pdf".into(),
            },
            Attachment {
                id: "a2".into(),
                name: "Rechnung_2.pdf".into(),
                content_type: "application/pdf".into(),
            },
        ],
        ..Default::default()
    }];
    ledger.save_page("a", &login(), batch, false).unwrap();
    let review = ledger.mail_review("a").unwrap();
    assert_eq!(review.candidates.len(), 2);
    {
        let db = ledger.conn.lock().unwrap();
        let ids: Vec<String> = db
            .query_row(
                "SELECT group_concat(attachment_id) FROM finance_candidates WHERE scope='a'",
                [],
                |r| r.get::<_, Option<String>>(0),
            )
            .unwrap()
            .expect("attachment ids")
            .split(',')
            .map(str::to_owned)
            .collect();
        assert_eq!(ids.len(), 2);
    }
}

#[test]
fn disconnect_keeps_retained_queue_scoped_to_the_last_mailbox() {
    let dir = tempfile::tempdir().unwrap();
    let ledger = FinanceLedger::open(dir.path().join("finance.sqlite")).unwrap();
    let first = login();
    let second = MailLogin {
        username: "second".into(),
        ..login()
    };
    let mut batch1 = page();
    batch1.messages = vec![Message {
        id: "m1".into(),
        subject: "Rechnung 1".into(),
        ..Default::default()
    }];
    ledger.save_page("a", &first, batch1, false).unwrap();
    let mut batch2 = page();
    batch2.messages = vec![Message {
        id: "m2".into(),
        subject: "Rechnung 2".into(),
        ..Default::default()
    }];
    ledger.save_page("a", &second, batch2, false).unwrap();
    ledger.mail_action("a", MailAction::Disconnect).unwrap();
    let review = ledger.mail_review("a").unwrap();
    assert_eq!(review.candidates.len(), 1);
    assert_eq!(review.candidates[0].subject, "Rechnung 2");
}

#[test]
fn table_rebuild_preserves_labels_and_foreign_key_with_foreign_keys_enabled() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.sqlite");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys=ON;
         CREATE TABLE finance_candidates (
             id TEXT PRIMARY KEY, scope TEXT NOT NULL, mailbox TEXT NOT NULL,
             message_id TEXT NOT NULL, sender TEXT NOT NULL, subject TEXT NOT NULL,
             received TEXT NOT NULL, reason TEXT NOT NULL, decision TEXT,
             UNIQUE(scope, mailbox, message_id)
         );
         CREATE TABLE finance_mail_labels (
             candidate TEXT PRIMARY KEY REFERENCES finance_candidates(id) ON DELETE CASCADE,
             invoice INTEGER NOT NULL CHECK(invoice IN (0,1))
         );
         INSERT INTO finance_candidates VALUES
             ('c1','a','box','m1','s','Rechnung','2026-01-01','Attachment',NULL);
         INSERT INTO finance_mail_labels VALUES ('c1',1);",
    )
    .unwrap();
    drop(conn);
    let ledger = FinanceLedger::open(&path).unwrap();
    let db = ledger.conn.lock().unwrap();
    let labels: i64 = db
        .query_row("SELECT count(*) FROM finance_mail_labels", [], |r| r.get(0))
        .unwrap();
    assert_eq!(labels, 1);
    let fk: String = db
        .query_row(
            "SELECT sql FROM sqlite_master WHERE name='finance_mail_labels'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(fk.contains("REFERENCES finance_candidates(id)"));
}

#[test]
fn legacy_null_and_empty_attachment_ids_are_reconciled_before_unique_index() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.sqlite");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "CREATE TABLE finance_entries (
           id TEXT PRIMARY KEY, account_scope TEXT NOT NULL, kind TEXT NOT NULL,
           vendor TEXT NOT NULL, description TEXT NOT NULL, category TEXT NOT NULL,
           amount_cents INTEGER NOT NULL, currency TEXT NOT NULL, entry_date TEXT NOT NULL,
           status TEXT NOT NULL, cloud_file_path TEXT, invoice_identity TEXT,
           created_at TEXT NOT NULL, updated_at TEXT NOT NULL);
         INSERT INTO finance_entries VALUES
           ('e1','a','invoice','Example GmbH','Rechnung','General',11900,'EUR','2026-01-01','pending',NULL,NULL,'2026-01-01','2026-01-01');
         CREATE TABLE finance_candidates (
           id TEXT PRIMARY KEY, scope TEXT NOT NULL, mailbox TEXT NOT NULL,
           message_id TEXT NOT NULL, sender TEXT NOT NULL, subject TEXT NOT NULL,
           received TEXT NOT NULL, reason TEXT NOT NULL, decision TEXT,
           attachment_id TEXT, entry_id TEXT
         );
         INSERT INTO finance_candidates VALUES
           ('c1','a','box','m1','s','Rechnung','2026-01-01','Body',NULL,NULL,NULL),
           ('c2','a','box','m1','s','Rechnung','2026-01-01','Body','entry','','e1'),
           ('c3','a','box','m2','s','Rechnung','2026-01-01','Body',NULL,NULL,NULL),
           ('c4','a','box','m2','s','Rechnung','2026-01-01','Body','dismissed','',NULL);
         CREATE TABLE finance_mail_labels (
           candidate TEXT PRIMARY KEY REFERENCES finance_candidates(id) ON DELETE CASCADE,
           invoice INTEGER NOT NULL, kind TEXT NOT NULL DEFAULT 'ranking'
         );
         INSERT INTO finance_mail_labels VALUES ('c1',0,'ranking'),('c2',1,'accepted'),('c4',0,'ranking');",
    )
    .unwrap();
    drop(conn);
    let ledger = FinanceLedger::open(&path).unwrap();
    let review = ledger.mail_review("a").unwrap();
    assert!(review.candidates.is_empty());
    let db = ledger.conn.lock().unwrap();
    let total: i64 = db
        .query_row("SELECT count(*) FROM finance_candidates", [], |r| r.get(0))
        .unwrap();
    assert_eq!(total, 2);
    let entry_link: String = db
        .query_row("SELECT entry_id FROM finance_candidates c JOIN finance_mail_labels l ON l.candidate=c.id
                   WHERE c.decision='entry' AND l.kind='accepted' AND l.invoice=1", [], |r| r.get(0))
        .unwrap();
    assert_eq!(entry_link, "e1");
    assert_eq!(
        db.query_row("SELECT count(*) FROM finance_mail_labels", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn legacy_accepted_label_cannot_move_to_an_automatic_ledger_link() {
    let ledger = FinanceLedger::open(":memory:").unwrap();
    let db = ledger.conn.lock().unwrap();
    db.execute_batch(
        "DROP INDEX finance_candidate_identity;
         INSERT INTO finance_entries
         (id,account_scope,kind,vendor,description,category,amount_cents,currency,entry_date,status,created_at,updated_at)
         VALUES ('live','a','invoice','supplier','','General',11900,'EUR','2026','pending','2026','2026');
         INSERT INTO finance_candidates
         (id,scope,mailbox,message_id,sender,subject,received,reason,decision,entry_id,attachment_id,auto_added)
         VALUES ('old','a','box','m','supplier','Invoice','2026','Body','entry','deleted',NULL,0),
                ('current','a','box','m','supplier','Invoice','2026','Body','auto','live','',1);
         INSERT INTO finance_mail_labels VALUES ('old',1,'accepted');"
    ).unwrap();
    initialize(&db).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM finance_mail_labels WHERE kind='accepted'",
            [],
            |r| r.get::<_, u32>(0)
        )
        .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT entry_id FROM finance_candidates", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "live"
    );
}

#[test]
fn upgrade_stages_only_missing_siblings_once_and_preserves_checkpoint() {
    let ledger = FinanceLedger::open(":memory:").unwrap();
    ledger.save_page("a", &login(), page(), false).unwrap();
    let db = ledger.conn.lock().unwrap();
    db.execute_batch("DELETE FROM finance_meta WHERE key='mixed_attachments_v1';
        UPDATE finance_candidates SET decision='dismissed',
        attachments_json=json_insert(attachments_json,'$[#]',json_object('id','missing','name','scan.pdf','content_type','application/pdf'))
        WHERE message_id='two';").unwrap();
    initialize(&db).unwrap();
    let json: String = db
        .query_row(
            "SELECT attachments_json FROM finance_mail_staging WHERE message_id='two'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let files: Vec<Attachment> = serde_json::from_str(&json).unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].id, "missing");
    db.execute_batch("DELETE FROM finance_mail_staging")
        .unwrap();
    initialize(&db).unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM finance_mail_staging", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row(
            "SELECT decision FROM finance_candidates WHERE message_id='two'",
            [],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        "dismissed"
    );
    assert_eq!(
        db.query_row("SELECT cursor FROM finance_mail", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "checkpoint"
    );
}

#[test]
fn named_invoice_does_not_hide_a_second_neutral_attachment() {
    let ledger = FinanceLedger::open(":memory:").unwrap();
    let mut batch = page();
    batch.messages.retain(|m| m.id == "two");
    batch.messages[0].attachments.push(Attachment {
        id: "neutral".into(),
        name: "scan.pdf".into(),
        content_type: "application/pdf".into(),
    });
    ledger.save_page("a", &login(), batch, false).unwrap();
    let db = ledger.conn.lock().unwrap();
    let json: String = db
        .query_row(
            "SELECT attachments_json FROM finance_mail_staging WHERE done=0",
            [],
            |r| r.get(0),
        )
        .unwrap();
    let staged: Vec<Attachment> = serde_json::from_str(&json).unwrap();
    assert_eq!(staged.len(), 1);
    assert_eq!(staged[0].id, "neutral");
    assert_eq!(
        db.query_row("SELECT attachment_id FROM finance_candidates", [], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "att-1"
    );
}
