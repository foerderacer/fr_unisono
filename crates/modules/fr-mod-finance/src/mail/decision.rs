//! Explainable invoice decision model plus deterministic financial checks.
//! Nothing here sends documents or approves payments; it only decides whether a
//! candidate is safe to add as a Pending ledger entry or needs human attention.
use std::collections::{HashMap, HashSet};

use super::document::{DocumentKind, InvoiceFields};
use super::review::{CheckStatus, InvoiceCheck};

const AUTO_THRESHOLD: i32 = 75;

#[derive(Debug, Clone, Default)]
pub(super) struct History {
    pub vendors: HashSet<String>,
    pub vendor_ibans: HashMap<String, String>,
    pub invoice_keys: HashSet<String>,
    pub fingerprints: HashSet<String>,
}

#[derive(Debug, Clone)]
pub(super) struct Assessment {
    pub score: i32,
    pub checks: Vec<InvoiceCheck>,
    pub auto_add: bool,
    pub summary: String,
}

pub(super) fn invoice_key(vendor: Option<&str>, number: Option<&str>) -> Option<String> {
    let vendor = normalize_key(vendor?);
    let number = normalize_key(number?);
    if vendor.is_empty() || number.is_empty() {
        return None;
    }
    Some(format!("{vendor}\0{number}"))
}

pub(crate) fn normalize_key(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

fn check(
    name: &str,
    status: CheckStatus,
    detail: impl Into<String>,
    points: i32,
) -> (InvoiceCheck, i32) {
    (
        InvoiceCheck {
            name: name.into(),
            status,
            detail: detail.into(),
        },
        points,
    )
}

pub(super) fn assess(fields: &InvoiceFields, history: &History) -> Assessment {
    let mut score = 0;
    let mut checks = Vec::new();
    macro_rules! add {
        ($name:expr, $status:expr, $detail:expr, $points:expr $(,)?) => {{
            let (c, p) = check($name, $status, $detail, $points);
            checks.push(c);
            score += p;
        }};
    }

    if fields.structured {
        add!(
            "Structured e-invoice",
            CheckStatus::Pass,
            "Found structured invoice data.",
            50,
        );
    }
    if fields.kind.is_invoice() {
        add!(
            "Document type",
            CheckStatus::Pass,
            "Recognized as an invoice.",
            15,
        );
    } else if fields.kind.is_other_document() {
        add!(
            "Document type",
            CheckStatus::Warning,
            format!("Looks like a {:?} rather than an invoice.", fields.kind),
            -60,
        );
    } else {
        add!(
            "Document type",
            CheckStatus::Warning,
            if fields.structured {
                "The invoice type is missing or needs manual review."
            } else {
                "No clear invoice wording found in the document."
            },
            -10,
        );
    }
    if fields.scanned && !fields.structured {
        add!(
            "Readable text",
            CheckStatus::Warning,
            "The attachment has no readable text layer. Open the original to verify it.",
            -25,
        );
    }
    if fields.invoice_number.is_some() {
        add!(
            "Invoice number",
            CheckStatus::Pass,
            "Found an invoice number.",
            20
        );
    } else {
        add!(
            "Invoice number",
            CheckStatus::Warning,
            "Invoice number could not be read.",
            0,
        );
    }
    match (fields.gross_cents, fields.currency.as_deref()) {
        (Some(gross), Some(currency)) => add!(
            "Amount",
            CheckStatus::Pass,
            format!("Total {:.2} {currency}.", gross as f64 / 100.0),
            15,
        ),
        _ => add!(
            "Amount",
            CheckStatus::Warning,
            "Total amount or currency could not be read.",
            0,
        ),
    }
    if [
        fields.net_cents,
        fields.vat_cents,
        fields.gross_cents,
        fields.prepaid_cents,
        fields.payable_rounding_cents,
        fields.due_payable_cents,
    ]
    .into_iter()
    .flatten()
    .any(|v| v.unsigned_abs() > crate::MAX_ABS_AMOUNT_CENTS as u64)
    {
        add!(
            "Amount range",
            CheckStatus::Warning,
            "An invoice amount exceeds the ledger limit.",
            0
        );
    }
    if fields.gross_cents.is_some_and(|gross| gross <= 0)
        || fields.prepaid_cents.is_some_and(|prepaid| prepaid < 0)
        || fields
            .payable_cents()
            .is_some_and(|due| due <= 0 || due > crate::MAX_ABS_AMOUNT_CENTS)
    {
        add!(
            "Payment amount",
            CheckStatus::Warning,
            "Check the total, prepayment and remaining balance before adding this invoice.",
            0,
        );
    }
    if fields.incomplete_text {
        add!(
            "Document completeness",
            CheckStatus::Warning,
            "Finance could only check part of the text. Verify the balance on the original.",
            0,
        );
    }
    if !fields.structured && fields.due_payable_cents.is_none() {
        add!(
            "Payable balance",
            CheckStatus::Warning,
            "No clear balance due was found. Check the original for payments or credits.",
            0,
        );
    } else if fields.ambiguous_balance {
        add!(
            "Payable balance",
            CheckStatus::Warning,
            "Check the payment details and remaining balance in the original document.",
            0,
        );
    } else if let Some(due) = fields.due_payable_cents {
        let prepaid = fields.prepaid_cents.unwrap_or(0);
        let rounding = fields.payable_rounding_cents.unwrap_or(0);
        let expected = fields
            .gross_cents
            .map(|gross| i128::from(gross) - i128::from(prepaid) + i128::from(rounding));
        if expected.is_none_or(|value| value != i128::from(due)) {
            add!(
                "Payable balance",
                CheckStatus::Warning,
                "Due payable amount does not match grand total minus prepayment.",
                0,
            );
        } else {
            add!(
                "Payable balance",
                CheckStatus::Pass,
                "Declared payable balance matches grand total and prepayment.",
                5,
            );
        }
    }
    if fields.currency_mismatch {
        add!(
            "Currency check",
            CheckStatus::Warning,
            "Net, VAT and gross amounts use different currencies.",
            0,
        );
    }
    let mut math_ok = false;
    if let (Some(net), Some(vat), Some(gross)) =
        (fields.net_cents, fields.vat_cents, fields.gross_cents)
    {
        if (i128::from(net) + i128::from(vat) - i128::from(gross)).abs() <= 2 {
            math_ok = true;
            add!(
                "Math check",
                CheckStatus::Pass,
                "Net amount + VAT equals the gross total.",
                10,
            );
        } else {
            add!(
                "Math check",
                CheckStatus::Warning,
                "Net amount + VAT does not match the gross total.",
                -10,
            );
        }
    } else {
        add!(
            "Math check",
            CheckStatus::Warning,
            "Net, VAT and gross amounts could not all be verified.",
            0,
        );
    }
    match fields.recipient.as_deref() {
        Some(r)
            if normalize_key(r).contains("förderacer")
                || normalize_key(r).contains("foerderacer") =>
        {
            add!(
                "Billing address",
                CheckStatus::Pass,
                "Addressed to FördeRacer.",
                15,
            );
        }
        Some(_) => add!(
            "Billing address",
            CheckStatus::Warning,
            "Recipient does not mention FördeRacer.",
            0,
        ),
        None => add!(
            "Billing address",
            CheckStatus::Warning,
            "Recipient could not be checked automatically.",
            0,
        ),
    }
    let vendor_key = fields
        .vendor
        .as_deref()
        .map(normalize_key)
        .unwrap_or_default();
    let known_vendor = !vendor_key.is_empty() && history.vendors.contains(&vendor_key);
    if known_vendor {
        add!("Supplier", CheckStatus::Pass, "Known supplier.", 10);
    } else {
        add!(
            "Supplier",
            CheckStatus::Warning,
            "New or unverified supplier.",
            0,
        );
    }
    if let Some(iban) = fields.iban.as_deref() {
        let compact: String = iban.chars().filter(|c| !c.is_whitespace()).collect();
        match history.vendor_ibans.get(&vendor_key) {
            Some(previous) if previous != &compact => add!(
                "Bank account",
                CheckStatus::Warning,
                "IBAN differs from the last verified bank account for this supplier.",
                0,
            ),
            Some(_) => add!("Bank account", CheckStatus::Pass, "Known IBAN.", 5),
            None => add!(
                "Bank account",
                CheckStatus::Info,
                "First IBAN seen for this supplier.",
                0
            ),
        }
    } else if history.vendor_ibans.contains_key(&vendor_key) {
        add!(
            "Bank account",
            CheckStatus::Warning,
            "Supplier has a verified IBAN, but none could be read from this document.",
            0,
        );
    }
    if let Some(key) = invoice_key(fields.vendor.as_deref(), fields.invoice_number.as_deref())
        && (history.invoice_keys.contains(&key)
            || fields
                .gross_cents
                .zip(fields.currency.as_deref())
                .map(|(amount, currency)| {
                    history
                        .fingerprints
                        .contains(&format!("{key}\0{amount}\0{currency}"))
                })
                .unwrap_or(false))
    {
        add!(
            "Duplicate check",
            CheckStatus::Warning,
            "An invoice with this supplier and number was already seen.",
            0,
        );
    }
    if fields.due_date.is_some() {
        add!("Payment deadline", CheckStatus::Pass, "Due date found.", 5);
    }

    let blocking = checks
        .iter()
        .any(|c| matches!(c.status, CheckStatus::Warning | CheckStatus::Fail));
    let auto_add =
        !blocking && score >= AUTO_THRESHOLD && math_ok && fields.kind == DocumentKind::Invoice;

    let summary = if auto_add {
        "Verified automatically · added to ledger as Pending"
    } else {
        let reasons: Vec<&str> = checks
            .iter()
            .filter(|c| c.status == CheckStatus::Warning)
            .map(|c| c.name.as_str())
            .collect();
        if reasons.is_empty() {
            "Not enough verified data to add automatically"
        } else {
            "Review required"
        }
    };
    Assessment {
        score,
        checks,
        auto_add,
        summary: summary.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invoice() -> InvoiceFields {
        InvoiceFields {
            invoice_number: Some("RE-2026-0481".into()),
            vendor: Some("Example Components GmbH".into()),
            recipient: Some("FördeRacer".into()),
            net_cents: Some(20000),
            vat_cents: Some(3800),
            gross_cents: Some(23800),
            currency: Some("EUR".into()),
            issue_date: Some("2026-12-01".into()),
            due_date: Some("2026-12-15".into()),
            iban: Some("DE89370400440532013000".into()),
            kind: DocumentKind::Invoice,
            structured: true,
            ..Default::default()
        }
    }

    fn verified_history() -> History {
        let mut history = History::default();
        history
            .vendors
            .insert(normalize_key("Example Components GmbH"));
        history.vendor_ibans.insert(
            normalize_key("Example Components GmbH"),
            "DE89370400440532013000".into(),
        );
        history
    }

    #[test]
    fn extreme_amounts_are_held_for_review_even_if_wrapping_would_balance() {
        let mut f = invoice();
        f.net_cents = Some(i64::MAX);
        f.vat_cents = Some(i64::MAX);
        f.gross_cents = Some(-2);
        f.prepaid_cents = Some(i64::MIN);
        f.payable_rounding_cents = Some(2);
        f.due_payable_cents = Some(i64::MIN);
        let result = assess(&f, &verified_history());
        assert!(!result.auto_add);
        for name in ["Amount range", "Math check", "Payable balance"] {
            assert!(
                result
                    .checks
                    .iter()
                    .any(|c| c.name == name && c.status == CheckStatus::Warning)
            );
        }
    }

    #[test]
    fn verified_structured_invoice_is_added_automatically() {
        let result = assess(&invoice(), &verified_history());
        assert!(result.auto_add, "{:?}", result.checks);
        assert!(result.score >= AUTO_THRESHOLD);
        assert!(
            result
                .checks
                .iter()
                .all(|c| c.status != CheckStatus::Warning)
        );
    }

    #[test]
    fn iban_change_quotation_and_math_mismatch_block_auto_add() {
        let mut history = History::default();
        history.vendor_ibans.insert(
            normalize_key("Example Components GmbH"),
            "DE89370400440532013000".into(),
        );
        let mut changed = invoice();
        changed.iban = Some("DE02120300000000202051".into());
        assert!(!assess(&changed, &history).auto_add);

        let mut quote = invoice();
        quote.kind = DocumentKind::Quotation;
        assert!(!assess(&quote, &History::default()).auto_add);

        let mut mismatch = invoice();
        mismatch.gross_cents = Some(25000);
        let result = assess(&mismatch, &History::default());
        assert!(!result.auto_add);
        assert!(result.checks.iter().any(|c| c.name == "Math check"));

        let mut incomplete = invoice();
        incomplete.net_cents = None;
        assert!(!assess(&incomplete, &verified_history()).auto_add);
        assert!(!assess(&invoice(), &History::default()).auto_add);

        let mut mixed = invoice();
        mixed.currency_mismatch = true;
        assert!(!assess(&mixed, &verified_history()).auto_add);
        assert!(
            assess(&mixed, &verified_history())
                .checks
                .iter()
                .any(|c| c.name == "Currency check" && c.status == CheckStatus::Warning)
        );
    }

    #[test]
    fn recipient_email_variant_is_recognized() {
        let mut fields = invoice();
        fields.recipient = Some("foerde.racer@fh-kiel.de".into());
        let result = assess(&fields, &verified_history());
        assert!(result.auto_add);
        assert!(
            result
                .checks
                .iter()
                .any(|c| c.name == "Billing address" && c.status == CheckStatus::Pass)
        );
    }

    #[test]
    fn duplicate_invoice_number_is_flagged() {
        let mut history = History::default();
        history.invoice_keys.insert(
            invoice_key(
                invoice().vendor.as_deref(),
                invoice().invoice_number.as_deref(),
            )
            .unwrap(),
        );
        let result = assess(&invoice(), &history);
        assert!(!result.auto_add);
        assert!(result.checks.iter().any(|c| c.name == "Duplicate check"));
    }
}
