//! TypeSafe Jev classification over the typed System One API.
//! Jev returns judgments (Choice / Noul); Finance code owns the facts,
//! thresholds, financial checks and the final decision.
use std::time::Duration;

use curl::easy::{Easy, List};
use serde::Deserialize;
use serde_json::json;

use super::document::DocumentKind;

const ENDPOINT: &str = "https://api.typesafe.ai/v1/systemone";
const MODEL: &str = "jev-latest";

#[derive(Debug, Clone)]
pub(super) struct JevVerdict {
    pub kind: DocumentKind,
    pub probability: f64,
    pub addressed: Option<f64>,
    pub model: String,
}

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    answers: Answers,
    #[serde(default)]
    model: String,
}

#[derive(Default, Deserialize)]
struct Answers {
    document_kind: Option<KindAnswer>,
    is_addressed_to_us: Option<NoulAnswer>,
}

#[derive(Deserialize)]
struct KindAnswer {
    choice: String,
    #[serde(default)]
    probabilities: std::collections::HashMap<String, f64>,
}

#[derive(Deserialize)]
struct NoulAnswer {
    noul: f64,
}

pub(super) fn classify(state: &str, api_key: &str) -> std::result::Result<JevVerdict, String> {
    let state = limit_state(state);
    let body = json!({
        "model": MODEL,
        "state": state,
        "questions": {
            "document_kind": {
                "type": "choice",
                "instructions": "Which type of business document is this? Judge from the document and email text only.",
                "criteria": {
                    "invoice": "A bill requesting payment for goods or services, including an e-invoice or invoice copy.",
                    "credit_note": "A credit note, refund or Gutschrift that reduces an earlier invoice.",
                    "reminder": "A payment reminder or Mahnung for an existing invoice.",
                    "cancellation": "A cancellation or Storno of an earlier document.",
                    "quotation": "An offer, quote or Angebot that is not yet a bill.",
                    "delivery_note": "A delivery note or Lieferschein without a payment request.",
                    "order_confirmation": "An order confirmation or Bestellbestätigung.",
                    "other": "Anything else, including newsletters, contracts or receipts that are not invoices."
                }
            },
            "is_addressed_to_us": {
                "type": "noul",
                "instructions": "Is FördeRacer named as the recipient or billing party in this document?"
            }
        }
    });
    let payload = serde_json::to_vec(&body)
        .map_err(|_| "Couldn't prepare the classification request.".to_string())?;
    let response = post(&payload, api_key)?;
    let parsed: Response = serde_json::from_slice(&response)
        .map_err(|_| "Jev returned an unexpected response.".to_string())?;

    let kind = parsed
        .answers
        .document_kind
        .as_ref()
        .map(|a| match a.choice.as_str() {
            "invoice" => DocumentKind::Invoice,
            "credit_note" => DocumentKind::CreditNote,
            "reminder" => DocumentKind::Reminder,
            "cancellation" => DocumentKind::Cancellation,
            "quotation" => DocumentKind::Quotation,
            "delivery_note" => DocumentKind::DeliveryNote,
            "order_confirmation" => DocumentKind::OrderConfirmation,
            _ => DocumentKind::Other,
        })
        .unwrap_or(DocumentKind::Other);
    let choice_prob = parsed
        .answers
        .document_kind
        .as_ref()
        .and_then(|a| a.probabilities.get(&a.choice).copied())
        .unwrap_or(0.0);
    let probability = choice_prob;
    Ok(JevVerdict {
        kind,
        probability,
        addressed: parsed
            .answers
            .is_addressed_to_us
            .as_ref()
            .map(|a| a.noul.clamp(0.0, 1.0)),
        model: if parsed.model.is_empty() {
            MODEL.into()
        } else {
            parsed.model
        },
    })
}

fn limit_state(state: &str) -> String {
    state.chars().take(16_000).collect()
}

fn post(payload: &[u8], api_key: &str) -> std::result::Result<Vec<u8>, String> {
    let key = api_key.trim();
    if key.len() < 16 {
        return Err("The TypeSafe API key doesn't look valid.".into());
    }
    if key.bytes().any(|b| b.is_ascii_control()) {
        return Err("The TypeSafe API key doesn't look valid.".into());
    }
    let mut conn = Easy::new();
    conn.url(ENDPOINT)
        .map_err(|_| "Couldn't contact the classification service.".to_string())?;
    conn.timeout(Duration::from_secs(25))
        .map_err(|_| "Couldn't contact the classification service.".to_string())?;
    conn.connect_timeout(Duration::from_secs(10))
        .map_err(|_| "Couldn't contact the classification service.".to_string())?;
    let mut headers = List::new();
    headers
        .append("Content-Type: application/json")
        .map_err(|_| "Couldn't contact the classification service.".to_string())?;
    headers
        .append(&format!("Authorization: Bearer {key}"))
        .map_err(|_| "Couldn't contact the classification service.".to_string())?;
    conn.http_headers(headers)
        .map_err(|_| "Couldn't contact the classification service.".to_string())?;
    conn.post_fields_copy(payload)
        .map_err(|_| "Couldn't contact the classification service.".to_string())?;
    let mut body = Vec::new();
    {
        let mut transfer = conn.transfer();
        transfer
            .write_function(|chunk| {
                if body.len() + chunk.len() > 1024 * 1024 {
                    return Ok(0);
                }
                body.extend_from_slice(chunk);
                Ok(chunk.len())
            })
            .map_err(|_| "Couldn't contact the classification service.".to_string())?;
        transfer.perform().map_err(|_| {
            "Couldn't reach the classification service. Check your network.".to_string()
        })?;
    }
    match conn
        .response_code()
        .map_err(|_| "Couldn't contact the classification service.".to_string())?
    {
        200 => Ok(body),
        401 | 403 => {
            Err("TypeSafe declined the API key. Update it in Finance → Invoice inbox.".into())
        }
        429 => Err("The classification service is busy. It will retry on the next check.".into()),
        _ => Err("The classification service couldn't classify this document right now.".into()),
    }
}

/// Build the state sent to Jev: document fields plus email/document text.
pub(super) fn state_text(
    fields: &super::document::InvoiceFields,
    subject: &str,
    sender: &str,
    body: &str,
    document_text: &str,
) -> String {
    let clean = |text: &str| redact_ibans(&limit(text, 10_000));
    let summary = json!({
        "email": {
            "subject": clean(subject),
            "sender": clean(sender),
            "message": redact_ibans(&limit(body, 3000)),
        },
        "extracted": {
            "documentKind": fields.kind,
            "structured": fields.structured,
            "invoiceNumber": fields.invoice_number.as_deref().map(clean),
            "vendor": fields.vendor.as_deref().map(clean),
            "recipient": fields.recipient.as_deref().map(clean),
            "net": fields.net_cents,
            "vat": fields.vat_cents,
            "gross": fields.gross_cents,
            "prepaid": fields.prepaid_cents,
            "duePayable": fields.due_payable_cents,
            "payableRounding": fields.payable_rounding_cents,
            "currency": fields.currency,
            "issueDate": fields.issue_date,
            "dueDate": fields.due_date,
        },
        "documentText": clean(document_text),
    });
    summary.to_string()
}

fn limit(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// Jev classifies document type and recipient only; strip bank account numbers.
fn valid_iban_checksum(candidate: &str) -> bool {
    let rearranged = format!("{}{}", &candidate[4..], &candidate[..4]);
    let mut remainder = 0u32;
    for c in rearranged.chars() {
        if !c.is_ascii_alphanumeric() {
            return false;
        }
        let value = if c.is_ascii_digit() {
            c.to_digit(10).unwrap()
        } else {
            c.to_ascii_uppercase() as u32 - 'A' as u32 + 10
        };
        for digit in format!("{value:02}").chars() {
            remainder = (remainder * 10 + digit.to_digit(10).unwrap()) % 97;
        }
    }
    remainder == 1
}

fn redact_ibans(text: &str) -> String {
    let Ok(prefix) = regex::Regex::new(r"(?i)[A-Z]{2}\d{2}") else {
        return text.to_owned();
    };
    let mut compact = String::new();
    // One byte index per compact byte (not per char) for UTF-8-safe slicing.
    let mut byte_indices = Vec::with_capacity(text.len() + 1);
    for (idx, c) in text.char_indices() {
        if !c.is_whitespace() {
            for _ in 0..c.len_utf8() {
                byte_indices.push(idx);
            }
            compact.push(c);
        }
    }
    byte_indices.push(text.len());
    let mut out = String::new();
    let mut last = 0;
    for m in prefix.find_iter(&compact) {
        let start = m.start();
        if start < last {
            continue;
        }
        let text_start = byte_indices[start];
        if text[..text_start]
            .chars()
            .next_back()
            .is_some_and(|c| c.is_alphanumeric())
        {
            continue;
        }
        let mut matched = None;
        let mut fallback = None;
        for len in 11..=30 {
            let end = start + 4 + len;
            if end > compact.len()
                || !compact[start + 4..end]
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric())
            {
                continue;
            }
            let text_end = byte_indices[end];
            let after_ok = text[text_end..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric());
            let candidate = &compact[start..end];
            if valid_iban_checksum(candidate) {
                matched = Some((text_start, text_end));
                break;
            }
            if after_ok && fallback.is_none() {
                fallback = Some((text_start, text_end));
            }
        }
        if let Some((s, e)) = matched.or(fallback) {
            out.push_str(&text[last..s]);
            out.push_str("[IBAN]");
            last = e;
        }
    }
    out.push_str(&text[last..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_system_one_answers() {
        let raw = r#"{
          "model": "jev-1.14.0",
          "answers": {
            "document_kind": { "type": "choice", "choice": "invoice", "confidence": 1.0,
              "probabilities": { "invoice": 0.97, "quotation": 0.03 } },
            "is_invoice": { "type": "noul", "noul": 0.98 },
            "is_addressed_to_us": { "type": "noul", "noul": 0.93 }
          }
        }"#;
        let parsed: Response = serde_json::from_str(raw).unwrap();
        assert_eq!(
            parsed.answers.document_kind.as_ref().unwrap().choice,
            "invoice"
        );
        assert_eq!(parsed.answers.is_addressed_to_us.unwrap().noul, 0.93);
    }

    #[test]
    fn state_text_redacts_ibans() {
        let state = state_text(
            &super::super::document::InvoiceFields::default(),
            "Rechnung",
            "vendor@example.org",
            "IBAN de89 3\r\n704 0044 0532\r\n  0130 00",
            "Zahlung auf DE89370400440532013000",
        );
        assert!(
            !state
                .to_ascii_lowercase()
                .contains("de89370400440532013000")
        );
        assert!(state.contains("[IBAN]"));

        let unicode = state_text(
            &super::super::document::InvoiceFields::default(),
            "Gr??e f?r F?rdeRacer",
            "vendor@example.org",
            "Rechnung mit de89 3704 0044 0532 0130 00 und weiteren Angaben",
            "",
        );
        assert!(
            !unicode
                .to_ascii_lowercase()
                .contains("de89370400440532013000")
        );

        let fields = super::super::document::InvoiceFields {
            vendor: Some("de89 3704 0044 0532 0130 00 GmbH".into()),
            ..Default::default()
        };
        let state = state_text(
            &fields,
            "Gr??e: de89 3704 0044 0532 0130 00 GmbH",
            "de89 3704 0044 0532 0130 00",
            "",
            "",
        );
        assert!(
            !state
                .to_ascii_lowercase()
                .contains("de89 3704 0044 0532 0130 00")
        );
    }

    #[test]
    fn rejects_invalid_api_keys_before_network() {
        assert!(classify("state", "short").is_err());
        assert!(classify("state", "bad\nkey").is_err());
    }
}
