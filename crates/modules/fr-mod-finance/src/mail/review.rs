//! Prioritize existing matches. A label describes a message, never its payment status.
use fr_core::Result;
use rusqlite::{Connection, params};
use serde::{Deserialize, Serialize};
use specta::Type;

use super::{invalid, invoice_term, sqlite_err};

// The original queue stored the attachment name as part of this display string.
pub(super) const ATTACHMENT_PREFIX: &str = "Attachment · ";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum InvoiceLabel {
    Unsorted,
    Invoice,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum CheckStatus {
    Pass,
    Warning,
    Fail,
    Info,
}

#[derive(Debug, Clone, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InvoiceCheck {
    pub name: String,
    pub status: CheckStatus,
    pub detail: String,
}

#[derive(Serialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InvoiceCandidate {
    pub id: String,
    pub sender: String,
    pub subject: String,
    pub received: String,
    pub reason: String,
    pub label: InvoiceLabel,
    pub score: Option<i32>,
    pub checks: Vec<InvoiceCheck>,
    pub assessment: Option<String>,
    pub attachment_path: Option<String>,
    pub attachment_name: Option<String>,
    pub body: String,
    pub fields: Option<super::InvoiceFields>,
}

pub(super) fn label(
    db: &Connection,
    scope: &str,
    mailbox: Option<&str>,
    id: &str,
    label: InvoiceLabel,
) -> Result<()> {
    let count = if label == InvoiceLabel::Unsorted {
        db.execute(
            "DELETE FROM finance_mail_labels WHERE candidate IN
                (SELECT id FROM finance_candidates
                 WHERE scope=?1 AND (?2 IS NULL OR mailbox=?2) AND id=?3 AND decision IS NULL)",
            params![scope, mailbox, id],
        )
    } else {
        db.execute(
            "INSERT INTO finance_mail_labels(candidate,invoice)
                SELECT id,?4 FROM finance_candidates
                 WHERE scope=?1 AND (?2 IS NULL OR mailbox=?2) AND id=?3 AND decision IS NULL
             ON CONFLICT(candidate) DO UPDATE SET invoice=excluded.invoice",
            params![scope, mailbox, id, label == InvoiceLabel::Invoice],
        )
    }
    .map_err(sqlite_err)?;
    if count == 0 {
        return Err(invalid("This message is no longer available for labeling."));
    }
    Ok(())
}

impl InvoiceCandidate {
    // Relative order only. Neither a probability nor a check of the underlying document.
    fn priority(&mut self, positive: u32, negative: u32) -> i8 {
        if self.label != InvoiceLabel::Unsorted {
            return 0;
        }
        let subject = self.subject.to_lowercase();
        let attachment = self.reason.starts_with(ATTACHMENT_PREFIX);
        let mut rank = match (attachment, invoice_term(&subject)) {
            (true, true) => 4,
            (true, false) => 3,
            (false, true) => 2,
            (false, false) => 1,
        };
        let other = subject.split(|c: char| !c.is_alphabetic()).any(|word| {
            matches!(
                word,
                "angebot"
                    | "bestellbestätigung"
                    | "lieferschein"
                    | "mahnung"
                    | "gutschrift"
                    | "storno"
                    | "quote"
                    | "quotation"
                    | "reminder"
            )
        }) || subject.contains("credit note")
            || subject.contains("order confirmation");
        if other {
            rank -= 3;
            self.reason
                .push_str(" · Subject suggests another document type");
        }
        // Only unanimous examples from this sender in this exact mailbox can
        // change the order, and only by one step. Never hide a sender.
        if positive >= 3 && negative == 0 {
            rank += 1;
            self.reason
                .push_str(&format!(" · {positive} invoices marked from this sender"));
        } else if negative >= 3 && positive == 0 {
            rank -= 1;
            self.reason.push_str(&format!(
                " · {negative} other messages marked from this sender"
            ));
        }
        rank
    }
}

pub(super) fn queue(
    db: &Connection,
    scope: &str,
    mailbox: Option<&str>,
) -> Result<Vec<InvoiceCandidate>> {
    let mut query = db
        .prepare(
            "WITH examples AS (
             SELECT c.mailbox,lower(c.sender) AS sender_key,
                 sum(l.invoice) AS positive, sum(1-l.invoice) AS negative
             FROM finance_candidates c JOIN finance_mail_labels l ON l.candidate=c.id
             WHERE c.scope=?1 AND (?2 IS NULL OR c.mailbox=?2) AND instr(c.sender,'@')>1
             GROUP BY c.mailbox,lower(c.sender)
         )
         SELECT c.id,c.sender,c.subject,c.received,c.reason,l.invoice,
             coalesce(e.positive,0),coalesce(e.negative,0),c.analysis_json,c.attachment_path,c.attachment_name,coalesce(c.body,'')
         FROM finance_candidates c
         LEFT JOIN finance_mail_labels l ON l.candidate=c.id
         LEFT JOIN examples e ON e.mailbox=c.mailbox AND e.sender_key=lower(c.sender)
         WHERE c.scope=?1 AND (?2 IS NULL OR c.mailbox=?2) AND c.decision IS NULL
         ORDER BY c.received DESC,c.id",
        )
        .map_err(sqlite_err)?;
    let mut ranked = query
        .query_map(params![scope, mailbox], |r| {
            let analysis_raw: Option<String> = r.get(8)?;
            let analysis: Option<super::StoredAnalysis> = analysis_raw
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok());
            let mut item = InvoiceCandidate {
                id: r.get(0)?,
                sender: r.get(1)?,
                subject: r.get(2)?,
                received: r.get(3)?,
                reason: r.get(4)?,
                label: match r.get::<_, Option<bool>>(5)? {
                    None => InvoiceLabel::Unsorted,
                    Some(true) => InvoiceLabel::Invoice,
                    Some(false) => InvoiceLabel::Other,
                },
                score: analysis.as_ref().map(|a| a.score),
                checks: analysis
                    .as_ref()
                    .map(|a| a.checks.clone())
                    .unwrap_or_default(),
                assessment: analysis.as_ref().map(|a| a.summary.clone()),
                attachment_path: r.get(9)?,
                attachment_name: r.get(10)?,
                body: r.get(11)?,
                fields: analysis.as_ref().map(|a| a.fields.clone()),
            };
            let rank = if let Some(analysis) = &analysis {
                6 + i8::from(
                    analysis
                        .checks
                        .iter()
                        .any(|c| c.status == CheckStatus::Warning),
                )
            } else {
                item.priority(r.get(6)?, r.get(7)?)
            };
            if let Some(analysis) = &analysis {
                if let Some(number) = &analysis.fields.invoice_number {
                    item.reason.push_str(&format!(" · Invoice {number}"));
                }
                if let Some(amount) = analysis.fields.gross_cents
                    && let Some(currency) = &analysis.fields.currency
                {
                    item.reason
                        .push_str(&format!(" · {:.2} {currency}", amount as f64 / 100.0));
                }
            }
            Ok((rank, item))
        })
        .map_err(sqlite_err)?
        .collect::<rusqlite::Result<Vec<_>>>()
        .map_err(sqlite_err)?;
    ranked.sort_by_key(|(rank, _)| std::cmp::Reverse(*rank));
    Ok(ranked.into_iter().map(|(_, item)| item).collect())
}
