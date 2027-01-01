//! Local document intelligence: read invoice XML (XRechnung, ZUGFeRD, UBL)
//! and PDF text, then extract financial fields without external services.
use roxmltree::Document as XmlDocument;
use serde::{Deserialize, Serialize};
use specta::Type;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub enum DocumentKind {
    Invoice,
    CreditNote,
    Reminder,
    Cancellation,
    Quotation,
    DeliveryNote,
    OrderConfirmation,
    #[default]
    Other,
}

impl DocumentKind {
    pub fn is_invoice(self) -> bool {
        matches!(self, Self::Invoice)
    }

    pub fn is_other_document(self) -> bool {
        matches!(
            self,
            Self::CreditNote
                | Self::Reminder
                | Self::Cancellation
                | Self::Quotation
                | Self::DeliveryNote
                | Self::OrderConfirmation
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, Type)]
#[serde(rename_all = "camelCase")]
pub struct InvoiceFields {
    pub invoice_number: Option<String>,
    pub vendor: Option<String>,
    pub recipient: Option<String>,
    #[specta(type = Option<f64>)]
    pub net_cents: Option<i64>,
    #[specta(type = Option<f64>)]
    pub vat_cents: Option<i64>,
    #[specta(type = Option<f64>)]
    pub gross_cents: Option<i64>,
    pub currency: Option<String>,
    pub issue_date: Option<String>,
    pub due_date: Option<String>,
    pub iban: Option<String>,
    pub kind: DocumentKind,
    pub structured: bool,
    pub scanned: bool,
    pub has_text: bool,
    pub currency_mismatch: bool,
    #[specta(type = Option<f64>)]
    pub prepaid_cents: Option<i64>,
    #[specta(type = Option<f64>)]
    pub due_payable_cents: Option<i64>,
    #[specta(type = Option<f64>)]
    pub payable_rounding_cents: Option<i64>,
    // Transient parser signal. The resulting review warning is persisted.
    #[serde(skip)]
    #[specta(skip)]
    pub ambiguous_balance: bool,
    #[serde(skip)]
    #[specta(skip)]
    pub incomplete_text: bool,
}

impl InvoiceFields {
    pub(super) fn payable_cents(&self) -> Option<i64> {
        if self.incomplete_text || self.ambiguous_balance {
            return None;
        }
        // Only structured invoices have well-defined semantics for omitted
        // adjustments. A gross total in free text never proves a balance due.
        if !self.structured {
            return self.due_payable_cents;
        }
        self.due_payable_cents.or_else(|| {
            let balance = i128::from(self.gross_cents?)
                - i128::from(self.prepaid_cents.unwrap_or(0))
                + i128::from(self.payable_rounding_cents.unwrap_or(0));
            i64::try_from(balance).ok()
        })
    }

    /// Merge fields found in the email body or sender without overwriting
    /// values that came from the document itself.
    fn merge_context(&mut self, body: &str, sender: &str) {
        if self.vendor.is_none() {
            self.vendor = Some(clean_vendor(sender));
        }
        if self.invoice_number.is_none() {
            self.invoice_number = find_invoice_number(body);
        }
        if self.issue_date.is_none() {
            self.issue_date =
                find_date(body, &["rechnungsdatum", "datum", "invoice date", "issued"]);
        }
        if self.due_date.is_none() {
            self.due_date = find_date(
                body,
                &[
                    "zahlbar bis",
                    "fällig",
                    "faellig",
                    "due date",
                    "payment due",
                ],
            );
        }
        if self.gross_cents.is_none() && !self.structured {
            let (amount, currency) = find_amount(
                body,
                &[
                    "rechnungsbetrag",
                    "gesamtbetrag",
                    "zu zahlender betrag",
                    "amount due",
                    "total",
                ],
            );
            if let (Some(existing), Some(found)) = (self.currency.as_deref(), currency.as_deref())
                && !existing.eq_ignore_ascii_case(found)
            {
                self.currency_mismatch = true;
            }
            self.gross_cents = amount;
            if self.currency.is_none() {
                self.currency = currency;
            }
        }
        if self.iban.is_none() {
            self.iban = find_iban(body);
        }
        if !self.has_text {
            self.kind = classify_document(&format!("{body} {sender}"));
        }
    }
}

/// Inspect one attachment and combine it with the enclosing email's context.
pub(super) fn from_email(body: &str, sender: &str, subject: &str) -> (InvoiceFields, String) {
    let mut fields = from_text(&format!("{subject}\n{body}"), body, sender);
    // The local mailbox cache stores at most 4,000 characters per message.
    fields.incomplete_text |= body.chars().count() >= 4000;
    fields.has_text = true;
    fields.merge_context(body, sender);
    (fields, limit_text(body))
}

pub(super) fn parse_attachment(
    name: &str,
    content_type: &str,
    bytes: &[u8],
    body: &str,
    sender: &str,
) -> (InvoiceFields, String) {
    let mut fields = InvoiceFields::default();
    let mut text = String::new();
    let lower = name.to_lowercase();
    let head = &bytes[..bytes.len().min(1024)];
    let pdf_header = head.windows(4).any(|w| w == b"%PDF");
    let is_pdf = pdf_header
        || ((lower.ends_with(".pdf") || content_type.contains("pdf"))
            && trimmed_text(bytes).is_none());
    let is_xml = lower.ends_with(".xml")
        || content_type.contains("xml")
        || bytes
            .iter()
            .take(64)
            .any(|b| !b.is_ascii_whitespace() && *b != 0xef && *b != 0xbb && *b != 0xbf)
            && trimmed_text(bytes)
                .map(|t| t.starts_with('<') || t.starts_with("<?xml"))
                .unwrap_or(false);

    if is_pdf {
        match pdf_source(bytes) {
            Ok(PdfSource::Embedded(xml)) => {
                fields = from_xml(&xml);
                text = limit_text(&xml);
                fields.scanned = !fields.structured;
            }
            Err(_) => fields.scanned = true,
            Ok(PdfSource::Pages {
                count,
                possible_scan,
            }) => {
                if let Some((extracted, complete)) = pdf_page_text(bytes, count) {
                    (fields, text) = extracted_text(&extracted, body, sender);
                    fields.incomplete_text |= !complete || possible_scan;
                } else {
                    fields.scanned = true;
                }
            }
        }
    } else if is_xml {
        if let Some(xml) = trimmed_text(bytes) {
            fields = from_xml(&xml);
            if fields.structured {
                text = limit_text(&xml);
            } else if XmlDocument::parse(&xml).is_err() {
                fields.scanned = true;
            } else {
                (fields, text) = extracted_text(&xml, body, sender);
            }
        } else {
            fields.scanned = true;
        }
    } else if let Some(plain) = trimmed_text(bytes) {
        (fields, text) = extracted_text(&plain, body, sender);
    } else {
        fields.scanned = true;
        fields.vendor = Some(clean_vendor(sender));
    }
    fields.merge_context(body, sender);
    (fields, text)
}

fn extracted_text(raw: &str, body: &str, sender: &str) -> (InvoiceFields, String) {
    let text = limit_text(raw);
    let mut fields = from_text(&text, body, sender);
    fields.has_text = true;
    fields.incomplete_text |= text.len() != raw.len();
    (fields, text)
}

// Keep page boundaries until coverage is checked. An extractor can return
// success with blank pages or stop early after the first readable page.
fn pdf_page_text(bytes: &[u8], expected: usize) -> Option<(String, bool)> {
    let pages: Vec<String> = match pdf_text(bytes) {
        Some(text) => text.split_terminator('\u{c}').map(str::to_owned).collect(),
        None => pdf_extract::extract_text_from_mem_by_pages(bytes).ok()?,
    };
    if pages.iter().all(|page| page.trim().is_empty()) {
        return None;
    }
    let complete = pages.len() == expected
        && pages.iter().all(|page| {
            // A page number or short running header alone is insufficient.
            page.chars().filter(|c| c.is_alphabetic()).nth(11).is_some()
        });
    Some((pages.join("\n"), complete))
}

/// Prefer Poppler's pdftotext when installed; fall back to the bundled Rust
/// extractor everywhere else. Reads from stdin so no temporary file is needed.
fn pdf_text(bytes: &[u8]) -> Option<String> {
    use std::io::{Read, Write};
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Condvar, Mutex};
    use std::time::Duration;
    let mut child = Command::new("pdftotext")
        .args(["-layout", "-enc", "UTF-8", "-", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let mut stdout = child.stdout.take()?;
    let data = bytes.to_vec();
    let writer = std::thread::spawn(move || {
        let _ = stdin.write_all(&data);
    });
    let child = Arc::new(Mutex::new(child));
    let done = Arc::new((Mutex::new(false), Condvar::new()));
    let watchdog_child = child.clone();
    let watchdog_done = done.clone();
    let watchdog = std::thread::spawn(move || {
        let (lock, cvar) = &*watchdog_done;
        let finished = cvar
            .wait_timeout_while(lock.lock().unwrap(), Duration::from_secs(15), |d| !*d)
            .unwrap();
        if !*finished.0
            && let Ok(mut guard) = watchdog_child.lock()
        {
            let _ = guard.kill();
        }
    });
    let mut out = Vec::new();
    const OUTPUT_LIMIT: u64 = 4 * 1024 * 1024;
    let complete = stdout
        .by_ref()
        .take(OUTPUT_LIMIT + 1)
        .read_to_end(&mut out)
        .is_ok_and(|n| n <= OUTPUT_LIMIT as usize);
    drop(stdout);
    let mut status = None;
    while status.is_none() {
        if let Ok(mut guard) = child.lock()
            && let Ok(finished) = guard.try_wait()
        {
            status = finished;
        }
        if status.is_none() {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
    let _ = writer.join();
    {
        let (lock, cvar) = &*done;
        *lock.lock().unwrap() = true;
        cvar.notify_one();
    }
    let _ = watchdog.join();
    if complete && status.is_some_and(|s| s.success()) {
        String::from_utf8(out).ok()
    } else {
        None
    }
}

fn limit_text(text: &str) -> String {
    text.chars().take(200_000).collect()
}

fn trimmed_text(bytes: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(bytes);
    let printable = text
        .chars()
        .filter(|c| !c.is_control() || matches!(c, '\n' | '\r' | '\t'))
        .collect::<String>();
    if printable
        .chars()
        .take(1000)
        .filter(|c| c.is_alphanumeric())
        .count()
        >= 8
        || printable.trim_start().starts_with('<')
    {
        Some(printable)
    } else {
        None
    }
}

enum PdfSource {
    Embedded(String),
    Pages { count: usize, possible_scan: bool },
}

// A scan may have a selectable letterhead or footer. Use the painted image
// area, not the source pixel dimensions or the length of the header. Allow
// small logos, but hold a page if images together cover over 5% of its area
// or we cannot establish their size (including nested forms).
fn page_may_contain_scan(doc: &lopdf::Document, page: lopdf::ObjectId) -> lopdf::Result<bool> {
    let dict = doc.get_dictionary(page)?;
    let content = lopdf::content::Content::decode(&doc.get_page_content(page)?)?;
    let mut scale = 1.0_f64;
    let mut saved = Vec::new();
    let mut painted = 0.0;
    for op in content.operations {
        match op.operator.as_str() {
            "q" => saved.push(scale),
            "Q" => {
                let Some(previous) = saved.pop() else {
                    return Ok(true);
                };
                scale = previous;
            }
            "cm" => {
                let [a, b, c, d, _, _] = op.operands.as_slice() else {
                    return Ok(true);
                };
                scale *= (f64::from(a.as_float()?) * f64::from(d.as_float()?)
                    - f64::from(b.as_float()?) * f64::from(c.as_float()?))
                .abs();
            }
            "BI" | "ID" | "EI" => return Ok(true),
            "Do" => {
                let [name] = op.operands.as_slice() else {
                    return Ok(true);
                };
                let xobject = dict
                    .get_deref(b"Resources", doc)?
                    .as_dict()?
                    .get_deref(b"XObject", doc)?
                    .as_dict()?
                    .get_deref(name.as_name()?, doc)?
                    .as_stream()?;
                if xobject.dict.get_deref(b"Subtype", doc)?.as_name()? != b"Image" {
                    return Ok(true);
                }
                painted += scale;
            }
            _ => (),
        }
    }
    if painted == 0.0 {
        return Ok(false);
    }
    let key = if dict.has(b"CropBox") {
        b"CropBox".as_slice()
    } else {
        b"MediaBox"
    };
    let [x0, y0, x1, y1] = dict.get_deref(key, doc)?.as_array()?.as_slice() else {
        return Ok(true);
    };
    let area =
        f64::from(x1.as_float()? - x0.as_float()?) * f64::from(y1.as_float()? - y0.as_float()?);
    Ok(!painted.is_finite() || !area.is_finite() || area <= 0.0 || painted > area * 0.05)
}

/// A broken or ambiguous attachment tree must never allow visible text or
/// another embedded invoice to override a structured credit note.
fn pdf_source(bytes: &[u8]) -> lopdf::Result<PdfSource> {
    use lopdf::Error;
    let doc = lopdf::Document::load_mem(bytes)?;
    let catalog = doc.catalog()?;
    let mut files = Vec::new();
    if catalog.has(b"Names") {
        let names = catalog.get_deref(b"Names", &doc)?.as_dict()?;
        if names.has(b"EmbeddedFiles") {
            let mut queue = vec![names.get(b"EmbeddedFiles")?];
            let mut visited = std::collections::HashSet::new();
            while let Some(node) = queue.pop() {
                let (id, object) = doc.dereference(node)?;
                if let Some(id) = id
                    && !visited.insert(id)
                {
                    return Err(Error::ReferenceCycle(id));
                }
                let tree = object.as_dict()?;
                if tree.has(b"Kids") {
                    let children = tree.get_deref(b"Kids", &doc)?.as_array()?;
                    if children.is_empty()
                        || tree.has(b"Names")
                        || children.len() + queue.len() > 256
                    {
                        return Err(Error::ReferenceLimit);
                    }
                    queue.extend(children);
                } else {
                    let entries = tree.get_deref(b"Names", &doc)?.as_array()?;
                    let (pairs, remainder) = entries.as_chunks::<2>();
                    if pairs.is_empty() || !remainder.is_empty() || files.len() + pairs.len() > 256
                    {
                        return Err(Error::InvalidStream("Invalid embedded file list".into()));
                    }
                    for [_, file] in pairs {
                        files.push(file);
                    }
                }
            }
        }
    }
    // Associated files can belong to pages, annotations, XObjects or other
    // containers in addition to the catalog. Traverse reachable objects once,
    // including direct dictionaries embedded in arrays and stream metadata.
    let mut pending = vec![doc.trailer.get(b"Root")?];
    let mut seen = std::collections::HashSet::new();
    while let Some(object) = pending.pop() {
        let (id, object) = doc.dereference(object)?;
        if id.is_some_and(|id| !seen.insert(id)) {
            continue;
        }
        let dict = match object {
            lopdf::Object::Dictionary(dict) => dict,
            lopdf::Object::Stream(stream) => &stream.dict,
            lopdf::Object::Array(array) => {
                pending.extend(array);
                continue;
            }
            _ => continue,
        };
        if dict.has(b"AF") {
            let associated = dict.get_deref(b"AF", &doc)?.as_array()?;
            if associated.is_empty() || files.len() + associated.len() > 512 {
                return Err(Error::InvalidStream("Invalid associated files".into()));
            }
            files.extend(associated);
        }
        // A file-attachment annotation can point straight at a file spec
        // without an AF array or an embedded file name tree.
        if dict.has(b"EF") {
            if files.len() >= 1024 {
                return Err(Error::ReferenceLimit);
            }
            files.push(object);
        }
        pending.extend(dict.iter().map(|(_, value)| value));
    }
    if files.is_empty() {
        let pages = doc.get_pages();
        let count = pages.len();
        let declared = catalog
            .get_deref(b"Pages", &doc)?
            .as_dict()?
            .get_deref(b"Count", &doc)?
            .as_i64()?;
        if count == 0 || count > 500 || declared != count as i64 {
            return Err(Error::InvalidStream("Unverified PDF page count".into()));
        }
        let possible_scan = pages
            .values()
            .any(|id| page_may_contain_scan(&doc, *id).unwrap_or(true));
        return Ok(PdfSource::Pages {
            count,
            possible_scan,
        });
    }
    // Treat every associated stream as evidence, including platform-specific
    // file variants. A filename or MIME type cannot prove a file is unrelated.
    // Only one unambiguous payload (possibly referenced repeatedly) can pass.
    let mut xml = None;
    let mut streams = std::collections::HashSet::new();
    for spec in files {
        let file = doc.dereference(spec)?.1.as_dict()?;
        let ef = file.get_deref(b"EF", &doc)?.as_dict()?;
        if ef.is_empty() {
            return Err(Error::DictKey("F".into()));
        }
        for (_, entry) in ef.iter() {
            let (id, object) = doc.dereference(entry)?;
            let stream = object.as_stream()?;
            if id.is_some_and(|id| !streams.insert(id)) {
                continue;
            }
            let text = String::from_utf8(stream.get_plain_content()?)
                .map_err(|_| Error::CharacterEncoding)?;
            if xml.as_ref().is_some_and(|previous| previous != &text) {
                return Err(Error::InvalidStream("Conflicting embedded invoices".into()));
            }
            xml = Some(text);
        }
    }
    xml.map(PdfSource::Embedded)
        .ok_or_else(|| Error::InvalidStream("Unrecognized associated document".into()))
}

fn local_name<'a>(node: roxmltree::Node<'a, '_>) -> &'a str {
    node.tag_name().name()
}

fn child_text<'a>(node: roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.descendants()
        .find(|n| local_name(*n) == name)
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn direct_child_text<'a>(node: roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
    node.children()
        .find(|n| n.is_element() && local_name(*n) == name)
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

// Only an unambiguous commercial invoice can be posted automatically.
// Corrections, self-billing and unfamiliar profiles need human review.
fn structured_kind(parent: roxmltree::Node<'_, '_>, name: &str) -> DocumentKind {
    let mut codes = parent.children().filter(|n| n.has_tag_name(name));
    let Some(code) = codes.next() else {
        return DocumentKind::Other;
    };
    if codes.next().is_some() || code.children().count() != 1 {
        return DocumentKind::Other;
    }
    match code.text().map(str::trim) {
        Some("380") => DocumentKind::Invoice,
        Some("261" | "381" | "396" | "532") => DocumentKind::CreditNote,
        _ => DocumentKind::Other,
    }
}

fn single_child<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    name: &str,
) -> Option<roxmltree::Node<'a, 'input>> {
    let mut matching = node.children().filter(|n| n.has_tag_name(name));
    let only = matching.next()?;
    matching.next().is_none().then_some(only)
}

// Settlement totals are document-level declarations. Never choose the first
// of several declarations, or let a nested extension stand in for the header.
fn settlement_amount(
    root: roxmltree::Node<'_, '_>,
    totals: Option<roxmltree::Node<'_, '_>>,
    names: &[&str],
    ambiguous: &mut bool,
) -> Option<i64> {
    let mut matches = root
        .descendants()
        .filter(|n| n.is_element() && names.contains(&local_name(*n)));
    let amount = matches.next()?;
    if matches.next().is_some() || amount.parent() != totals || amount.children().count() != 1 {
        *ambiguous = true;
        return None;
    }
    let parsed = amount.text().and_then(parse_xml_cents);
    *ambiguous |= parsed.is_none();
    parsed
}

fn from_xml(text: &str) -> InvoiceFields {
    let Ok(doc) = XmlDocument::parse(text) else {
        return InvoiceFields::default();
    };
    let root = doc.root_element();
    let root_name = local_name(root);
    let is_ubl = matches!(root_name, "Invoice" | "CreditNote");
    let is_cius = root_name == "CrossIndustryInvoice";
    if !is_ubl && !is_cius {
        return InvoiceFields::default();
    }
    let mut f = InvoiceFields {
        structured: true,
        has_text: true,
        ..Default::default()
    };
    if is_ubl {
        f.kind = if root_name == "CreditNote" {
            DocumentKind::CreditNote
        } else {
            structured_kind(root, "InvoiceTypeCode")
        };
        f.invoice_number = direct_child_text(root, "ID").map(str::to_owned);
        f.issue_date = child_text(root, "IssueDate").and_then(normalize_date);
        f.due_date = child_text(root, "DueDate").and_then(normalize_date);
        f.vendor = root
            .descendants()
            .find(|n| local_name(*n) == "AccountingSupplierParty")
            .and_then(|n| {
                ["RegistrationName", "PartyName", "Name"]
                    .iter()
                    .find_map(|name| child_text(n, name))
            })
            .map(str::to_owned);
        let totals = single_child(root, "LegalMonetaryTotal");
        let mut amount =
            |names: &[&str]| settlement_amount(root, totals, names, &mut f.ambiguous_balance);
        let payable = amount(&["PayableAmount"]);
        f.prepaid_cents = amount(&["PrepaidAmount", "TotalPrepaidAmount"]);
        f.payable_rounding_cents = amount(&["PayableRoundingAmount", "RoundingAmount"]);
        f.net_cents = amount(&["TaxExclusiveAmount"]);
        // Only the document TaxTotal is authoritative, never a line or VAT subtotal.
        f.vat_cents = single_child(root, "TaxTotal")
            .and_then(|n| single_child(n, "TaxAmount"))
            .and_then(|n| n.text())
            .and_then(parse_xml_cents);
        let prepaid = f.prepaid_cents.unwrap_or(0);
        let rounding = f.payable_rounding_cents.unwrap_or(0);
        f.gross_cents = amount(&["TaxInclusiveAmount"])
            .or_else(|| {
                f.net_cents
                    .zip(f.vat_cents)
                    .and_then(|(net, vat)| net.checked_add(vat))
            })
            .or_else(|| {
                payable.and_then(|p| {
                    i64::try_from(i128::from(p) + i128::from(prepaid) - i128::from(rounding)).ok()
                })
            });
        f.due_payable_cents = payable;
        f.iban = root
            .descendants()
            .find(|n| local_name(*n) == "PayeeFinancialAccount")
            .and_then(|n| child_text(n, "ID").filter(|s| looks_like_iban(s)))
            .or_else(|| child_text(root, "IBAN").filter(|s| looks_like_iban(s)))
            .map(str::to_owned);
        let customer = root
            .descendants()
            .find(|n| local_name(*n) == "AccountingCustomerParty")
            .and_then(|n| child_text(n, "RegistrationName"));
        f.recipient = customer.map(str::to_owned);
    } else {
        let mut headers = root
            .children()
            .filter(|n| n.has_tag_name("ExchangedDocument"));
        let exchanged = headers.next();
        if let Some(header) = exchanged
            && headers.next().is_none()
        {
            f.kind = structured_kind(header, "TypeCode");
        }
        f.invoice_number = exchanged
            .and_then(|n| child_text(n, "ID"))
            .filter(|s| !s.starts_with("urn:"))
            .map(str::to_owned);
        f.issue_date = child_text(root, "DateTimeString").and_then(normalize_date);
        f.due_date = root
            .descendants()
            .find(|n| local_name(*n) == "DueDateDateTime")
            .and_then(|n| child_text(n, "DateTimeString"))
            .and_then(normalize_date);
        f.vendor = root
            .descendants()
            .find(|n| local_name(*n) == "SellerTradeParty")
            .and_then(|n| {
                ["RegistrationName", "Name"]
                    .iter()
                    .find_map(|name| child_text(n, name))
            })
            .map(str::to_owned);
        let totals = single_child(root, "SupplyChainTradeTransaction")
            .and_then(|n| single_child(n, "ApplicableHeaderTradeSettlement"))
            .and_then(|n| single_child(n, "SpecifiedTradeSettlementHeaderMonetarySummation"));
        let mut amount =
            |names: &[&str]| settlement_amount(root, totals, names, &mut f.ambiguous_balance);
        f.prepaid_cents = amount(&["TotalPrepaidAmount", "PrepaidAmount"]);
        f.due_payable_cents = amount(&["DuePayableAmount"]);
        f.payable_rounding_cents = amount(&["RoundingAmount", "PayableRoundingAmount"]);
        // Validate net + VAT against the declared grand total, not the balance
        // remaining after prepayment.
        f.gross_cents = amount(&["GrandTotalAmount"]);
        f.net_cents = amount(&["TaxBasisTotalAmount", "NetTotalAmount"]);
        f.vat_cents = amount(&["TaxTotalAmount"]);
        f.iban = child_text(root, "IBANID")
            .or_else(|| {
                root.descendants()
                    .filter(|n| matches!(local_name(*n), "IBANID" | "ID"))
                    .filter_map(|n| n.text().map(str::trim).filter(|s| looks_like_iban(s)))
                    .next()
            })
            .map(str::to_owned);
        f.recipient = root
            .descendants()
            .find(|n| local_name(*n) == "BuyerTradeParty")
            .and_then(|n| {
                ["RegistrationName", "Name"]
                    .iter()
                    .find_map(|name| child_text(n, name))
            })
            .map(str::to_owned);
    }
    // Both supported e-invoice profiles declare a payable balance explicitly.
    // A missing balance cannot establish that the full gross amount is owed.
    f.ambiguous_balance |= f.due_payable_cents.is_none()
        || root.descendants().any(|n| {
            n.has_tag_name(if is_ubl {
                "DuePayableAmount"
            } else {
                "PayableAmount"
            })
        });
    let amounts: Vec<_> = root
        .descendants()
        .filter(|n| {
            n.is_element()
                && matches!(
                    local_name(*n),
                    "PayableAmount"
                        | "TaxInclusiveAmount"
                        | "TaxExclusiveAmount"
                        | "NetTotalAmount"
                        | "RoundingAmount"
                        | "TaxAmount"
                        | "GrandTotalAmount"
                        | "TaxBasisTotalAmount"
                        | "TaxTotalAmount"
                        | "PrepaidAmount"
                        | "TotalPrepaidAmount"
                        | "DuePayableAmount"
                        | "PayableRoundingAmount"
                )
        })
        .collect();
    // An unparseable declared total or adjustment must not silently become
    // a derived total or a zero adjustment, including when outside i64.
    if amounts
        .iter()
        .any(|n| n.children().count() != 1 || n.text().and_then(parse_xml_cents).is_none())
    {
        f.gross_cents = None;
    }
    let amount_currencies: Vec<String> = amounts
        .iter()
        .filter_map(|n| n.attribute("currencyID").map(str::to_ascii_uppercase))
        .collect();
    let declared = child_text(root, "InvoiceCurrencyCode")
        .or_else(|| child_text(root, "DocumentCurrencyCode"))
        .map(|c| c.to_ascii_uppercase());
    let mut all_currencies = amount_currencies.clone();
    if let Some(declared) = &declared {
        all_currencies.push(declared.clone());
    }
    f.currency_mismatch = all_currencies
        .iter()
        .any(|c| !supported_currency(c) || all_currencies.first().is_some_and(|first| first != c));
    f.currency = declared.or_else(|| amount_currencies.first().cloned());
    f.currency = f.currency.filter(|code| supported_currency(code));
    f
}

/// One optional sign and digits with up to two decimals. Currency belongs in XML metadata.
fn parse_xml_cents(raw: &str) -> Option<i64> {
    let s = raw.trim();
    let negative = s.starts_with('-');
    let s = s.strip_prefix(['-', '+']).unwrap_or(s);
    let (whole, frac) = match s.split_once('.') {
        Some((_, "")) => return None,
        Some((w, f)) => (w, f),
        None => (s, ""),
    };
    if whole.is_empty()
        || !whole.chars().all(|c| c.is_ascii_digit())
        || frac.len() > 2
        || !frac.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    let cents = format!("{frac}{}", "0".repeat(2 - frac.len()));
    let total = whole
        .parse::<i64>()
        .ok()?
        .checked_mul(100)?
        .checked_add(cents.parse::<i64>().ok()?)?;
    Some(if negative { -total } else { total })
}

// Match settlement labels separately from the gross total. A missing, conflicting
// or unreadable balance must not silently turn a partly paid bill into a full one.
fn text_settlement(text: &str, fields: &mut InvoiceFields) -> Vec<String> {
    use std::sync::LazyLock;
    static LABEL: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)\b(?:
                (?P<prepaid>
                    pre[-\s]?paid(?:\s+amount)? | pre[-\s]?payments? | advance\s+payments?
                    | deposit(?:\s+paid)? | payments?\s+(?:received|made|applied|to\s+date)
                    | (?:amount\s+)?paid(?:\s+in\s+full)? | settled
                    | (?:an|voraus|abschlags|teil)zahlung(?:en)? | vorkasse
                    | bezahlt | gezahlt | geleistet | beglichen | zahlungseingang
                    | erhaltene\s+zahlungen | verrechnete\s+zahlungen
                )
                | (?P<due>
                    amount\s+(?:due|payable|outstanding|(?:left\s+)?to\s+pay)
                    | (?:outstanding|remaining|open|unpaid)\s+(?:amount|balance)
                    | balance(?:\s+due|\s+payable)? | total\s+(?:due|payable)
                    | zu\s+zahlender\s+betrag | zu\s+zahlen | offener\s+betrag
                    | verbleibender\s+betrag | fälliger\s+betrag | noch\s+offen
                    | zahlbetrag | restbetrag | restzahlung | restsaldo | saldo
                )
                | (?P<round>rounding(?:\s+adjustment)? | rundung(?:sdifferenz)?)
            )\b",
        )
        .expect("settlement labels")
    });
    static VALUE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)^\s*[:=]?\s*(?:([a-z]{3}|€|£|\$)\s*)?([+-]?[0-9]+(?:[.,][0-9]{2})?)\s*([a-z]{3}|€|£|\$)?\s*$",
        ).expect("settlement amount")
    });
    let mut currencies = Vec::new();
    for line in text.lines() {
        let Some(label) = LABEL.captures(line) else {
            continue;
        };
        let tail = &line[label.get(0).unwrap().end()..];
        let Some(value) = VALUE.captures(tail) else {
            fields.ambiguous_balance = true;
            continue;
        };
        for index in [1, 3] {
            if let Some(code) = value.get(index) {
                let code = currency_from_symbol(&code.as_str().to_ascii_uppercase());
                fields.ambiguous_balance |= !supported_currency(&code);
                currencies.push(code);
            }
        }
        let Some(cents) = parse_xml_cents(&value[2].replace(',', ".")) else {
            fields.ambiguous_balance = true;
            continue;
        };
        let slot = if label.name("prepaid").is_some() {
            &mut fields.prepaid_cents
        } else if label.name("round").is_some() {
            &mut fields.payable_rounding_cents
        } else {
            &mut fields.due_payable_cents
        };
        if slot.replace(cents).is_some_and(|prior| prior != cents) {
            fields.ambiguous_balance = true;
        }
    }
    currencies
}

fn from_text(text: &str, body: &str, sender: &str) -> InvoiceFields {
    let combined = format!("{text}\n{body}");
    let mut f = InvoiceFields {
        invoice_number: find_invoice_number(text),
        // Line-based field readers inspect at most 500 lines. Never book from
        // a partial extraction, even if the opening page looks self-consistent.
        incomplete_text: text.lines().nth(500).is_some() || text.contains('\u{fffd}'),
        vendor: find_vendor(text),
        recipient: find_recipient(text),
        issue_date: find_date(text, &["rechnungsdatum", "datum", "invoice date", "issued"]),
        due_date: find_date(
            text,
            &[
                "zahlbar bis",
                "fällig",
                "faellig",
                "due date",
                "payment due",
            ],
        ),
        iban: find_iban(text),
        kind: classify_document(&combined),
        ..Default::default()
    };
    let mut currencies = text_settlement(text, &mut f);
    let (gross, gross_currency) = find_amount_filtered(
        text,
        &[
            "rechnungsbetrag",
            "gesamtbetrag",
            "bruttobetrag",
            "gross amount",
            "gross total",
            "invoice total",
            "grand total",
            "total amount",
            "total",
        ],
        &[
            "subtotal",
            "net total",
            "tax exclusive",
            "total due",
            "total payable",
            "total paid",
            "total prepaid",
            "total amount due",
            "total amount paid",
        ],
    );
    f.gross_cents = gross;
    if gross.is_none() && f.prepaid_cents.is_none() && f.payable_rounding_cents.is_none() {
        f.gross_cents = f.due_payable_cents;
    }
    let (net, net_currency) = find_amount(
        text,
        &["nettobetrag", "summe netto", "net amount", "subtotal"],
    );
    f.net_cents = net;
    let (vat, vat_currency) = find_amount(text, &["umsatzsteuer", "mwst", "vat", "tax amount"]);
    f.vat_cents = vat;
    currencies.extend(
        [
            gross_currency.clone(),
            net_currency.clone(),
            vat_currency.clone(),
        ]
        .into_iter()
        .flatten(),
    );
    f.currency_mismatch = currencies
        .iter()
        .any(|c| currencies.first().is_some_and(|first| first != c));
    f.currency = gross_currency
        .or(net_currency)
        .or(vat_currency)
        .or_else(|| currencies.first().cloned())
        .or_else(|| find_currency(text));
    if f.vendor.is_none() {
        f.vendor = Some(clean_vendor(sender));
    }
    f
}

pub(super) fn clean_vendor(sender: &str) -> String {
    let display = sender
        .split('<')
        .next()
        .unwrap_or(sender)
        .trim()
        .trim_matches('"')
        .trim();
    let source = if display.is_empty() {
        sender.split('@').nth(1).unwrap_or(sender)
    } else {
        display
    };
    source.chars().take(120).collect()
}

/// Require FördeRacer to appear in an explicit billing-party context, not just
/// anywhere in a reference or explanatory sentence.
fn find_recipient(text: &str) -> Option<String> {
    const LABELS: &[&str] = &[
        "rechnungsadresse",
        "rechnungsempfänger",
        "rechnung an",
        "bill to",
        "billed to",
        "invoice to",
        "kundenadresse",
        "kunde",
        "empfänger",
        "recipient",
        "customer",
    ];
    for line in text.lines().take(500) {
        let lower = line.to_lowercase();
        if LABELS.iter().any(|label| lower.contains(label))
            && (lower.contains("förderacer") || lower.contains("foerderacer"))
        {
            return Some("FördeRacer".into());
        }
    }
    None
}

fn find_vendor(text: &str) -> Option<String> {
    for line in text.lines() {
        let lower = line.to_lowercase();
        if [
            "aussteller",
            "rechnungssteller",
            "lieferant",
            "supplier",
            "vendor",
            "from:",
        ]
        .iter()
        .any(|label| lower.contains(label))
        {
            let value = line.split_once(':').map(|(_, v)| v).unwrap_or(line);
            let cleaned = value
                .trim()
                .trim_start_matches(|c: char| !c.is_alphanumeric())
                .trim();
            if cleaned.chars().count() >= 3 && cleaned.chars().count() <= 120 {
                return Some(cleaned.to_owned());
            }
        }
    }
    None
}

fn classify_document(text: &str) -> DocumentKind {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphabetic())
        .filter(|s| !s.is_empty())
        .collect();
    let has = |terms: &[&str]| words.iter().any(|w| terms.contains(w));
    if has(&["storno", "cancellation", "annullierung"]) {
        DocumentKind::Cancellation
    } else if has(&["gutschrift", "creditnote", "credit"]) || lower.contains("credit note") {
        DocumentKind::CreditNote
    } else if has(&["mahnung", "reminder", "dunning"]) {
        DocumentKind::Reminder
    } else if has(&["angebot", "quotation", "quote"]) {
        DocumentKind::Quotation
    } else if has(&["lieferschein", "deliverynote"]) || lower.contains("delivery note") {
        DocumentKind::DeliveryNote
    } else if has(&[
        "bestellbestätigung",
        "bestellbestaetigung",
        "orderconfirmation",
    ]) || lower.contains("order confirmation")
    {
        DocumentKind::OrderConfirmation
    } else if super::invoice_term(&lower) || lower.contains("amount due") {
        DocumentKind::Invoice
    } else {
        DocumentKind::Other
    }
}

fn find_invoice_number(text: &str) -> Option<String> {
    let lines = text.lines().take(500);
    let re = regex::Regex::new(
        r"(?i)(?:rechnungs[\s\-.]*(?:nummer|nr\.?)|invoice\s*(?:no\.?|number|#)|beleg[\s\-.]*nummer|document\s*no\.?)\s*[:#]?\s*([A-Z0-9][A-Z0-9\-/]{2,30})",
    )
    .ok()?;
    for line in lines {
        if let Some(cap) = re.captures(line) {
            return cap
                .get(1)
                .map(|m| clean_invoice_number(m.as_str()))
                .filter(|s| !s.is_empty());
        }
    }
    None
}

fn clean_invoice_number(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    for i in 1..chars.len() {
        if chars[i].is_ascii_uppercase()
            && chars[i - 1].is_ascii_digit()
            && chars[i..].iter().take(6).all(|c| c.is_ascii_alphabetic())
        {
            return chars[..i].iter().collect();
        }
    }
    raw.trim_matches('/').to_owned()
}

fn find_date(text: &str, labels: &[&str]) -> Option<String> {
    let re = regex::Regex::new(r"(\d{4}-\d{2}-\d{2}|\d{1,2}[./-]\d{1,2}[./-]\d{2,4})").ok()?;
    for line in text.lines().take(500) {
        let lower = line.to_lowercase();
        if labels.iter().any(|label| lower.contains(label))
            && let Some(cap) = re.captures(line)
            && let Some(date) = normalize_date(&cap[1])
        {
            return Some(date);
        }
    }
    None
}

fn normalize_date(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if let Ok(date) = chrono::NaiveDate::parse_from_str(raw, "%Y-%m-%d") {
        return Some(date.format("%Y-%m-%d").to_string());
    }
    for fmt in ["%d.%m.%Y", "%d/%m/%Y", "%d-%m-%Y", "%d.%m.%y", "%Y%m%d"] {
        if let Ok(date) = chrono::NaiveDate::parse_from_str(raw, fmt) {
            return Some(date.format("%Y-%m-%d").to_string());
        }
    }
    None
}

fn find_iban(text: &str) -> Option<String> {
    let re =
        regex::Regex::new(r"\b[A-Z]{2}\d{2}(?:\s?[A-Z0-9]{4}){2,7}(?:\s?[A-Z0-9]{1,4})?\b").ok()?;
    re.find(text)
        .map(|m| m.as_str().chars().filter(|c| !c.is_whitespace()).collect())
}

fn looks_like_iban(s: &str) -> bool {
    let compact: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    regex::Regex::new(r"^[A-Z]{2}\d{2}[A-Z0-9]{11,30}$")
        .ok()
        .is_some_and(|re| re.is_match(&compact))
}

pub(super) fn supported_currency(code: &str) -> bool {
    matches!(
        code,
        "EUR" | "USD" | "GBP" | "CHF" | "DKK" | "SEK" | "NOK" | "PLN"
    )
}

fn find_currency(text: &str) -> Option<String> {
    if text.contains('€') {
        Some("EUR".into())
    } else if text.contains('$') {
        Some("USD".into())
    } else if text.contains('£') {
        Some("GBP".into())
    } else {
        let re = regex::Regex::new(r"\b(EUR|USD|GBP|CHF|DKK|SEK|NOK|PLN)\b").ok()?;
        re.find(text).map(|m| m.as_str().to_owned())
    }
}

fn find_amount(text: &str, labels: &[&str]) -> (Option<i64>, Option<String>) {
    find_amount_filtered(text, labels, &[])
}

fn find_amount_filtered(
    text: &str,
    labels: &[&str],
    exclude: &[&str],
) -> (Option<i64>, Option<String>) {
    let re = regex::Regex::new(
        r"(-?[A-Z]{3}\s*)?(-?[0-9](?:[0-9\s.,]*[0-9])?)\s*(€|\$|£|EUR|USD|GBP|CHF)?",
    )
    .ok()
    .unwrap();
    for line in text.lines().take(500) {
        let lower = line.to_lowercase();
        if exclude.iter().any(|term| lower.contains(term))
            || !labels.iter().any(|label| lower.contains(label))
        {
            continue;
        }
        for cap in re.captures_iter(line) {
            // Skip percentages such as "19 %" before an amount on the same line.
            let following = line[cap.get(0).unwrap().end()..].trim_start();
            if following.starts_with('%') {
                continue;
            }
            let raw = cap.get(2).map(|m| m.as_str()).unwrap_or_default();
            let prefix_iso = cap
                .get(1)
                .map(|m| {
                    m.as_str()
                        .trim()
                        .trim_start_matches('-')
                        .to_ascii_uppercase()
                })
                .filter(|v| supported_currency(v));
            let suffix_iso = following
                .get(..3)
                .map(|v| v.to_ascii_uppercase())
                .filter(|v| supported_currency(v));
            let direct_currency = cap
                .get(3)
                .map(|m| currency_from_symbol(m.as_str()))
                .or(suffix_iso)
                .or(prefix_iso);
            let currency = direct_currency.clone().or_else(|| find_currency(line));
            let has_decimal = raw.contains([',', '.']);
            if (has_decimal || direct_currency.is_some())
                && let Some(mut cents) = parse_text_cents(raw, direct_currency.is_some())
            {
                let before = line[..cap.get(0).unwrap().start()].trim_end();
                if before.ends_with(['-', '−', '–', '('])
                    || following.starts_with(['-', '−', '–', ')'])
                    || cap
                        .get(1)
                        .is_some_and(|m| m.as_str().trim_start().starts_with('-'))
                {
                    cents = -cents.abs();
                }
                return (Some(cents), currency);
            }
        }
    }
    (None, None)
}

fn currency_from_symbol(symbol: &str) -> String {
    match symbol {
        "€" => "EUR",
        "$" => "USD",
        "£" => "GBP",
        other => other,
    }
    .to_owned()
}

fn parse_text_cents(raw: &str, allow_integer: bool) -> Option<i64> {
    if !raw.contains([',', '.']) {
        if !allow_integer {
            return None;
        }
        let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
        if digits.is_empty() || digits.len() > 12 {
            return None;
        }
        let amount = digits.parse::<i64>().ok()?.checked_mul(100)?;
        return Some(if raw.starts_with('-') {
            -amount
        } else {
            amount
        });
    }
    parse_cents(raw)
}

fn parse_cents(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    let negative = s.starts_with('-') || s.starts_with("EUR -");
    let s =
        s.trim_start_matches(|c: char| c.is_ascii_alphabetic() || c.is_whitespace() || c == '-');
    let (integer, cents) = if let Some(first) = s.rfind([',', '.']) {
        let (whole_part, frac_part) = s.split_at(first);
        let frac = &frac_part[1..];
        if frac.len() == 2 && frac.chars().all(|c| c.is_ascii_digit()) {
            (whole_part.to_owned(), frac.to_owned())
        } else if frac.len() == 3
            && frac.chars().all(|c| c.is_ascii_digit())
            && whole_part.chars().filter(|c| c.is_ascii_digit()).count() <= 3
        {
            // German thousands separator: 1.234 or 1,234
            (format!("{whole_part}{frac}"), "00".to_owned())
        } else {
            return None;
        }
    } else if s.chars().all(|c| c.is_ascii_digit()) {
        // EN 16931 XML allows integer decimals such as "10" or "228".
        (s.to_owned(), "00".to_owned())
    } else {
        return None;
    };
    let digits: String = integer.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() || digits.len() > 12 {
        return None;
    }
    let units: i64 = digits.parse().ok()?;
    let cents_num: i64 = cents.parse().ok()?;
    let total = units.checked_mul(100)?.checked_add(cents_num)?;
    Some(if negative { -total } else { total })
}

#[cfg(test)]
mod tests {
    use super::*;

    const CII: &str = "<CrossIndustryInvoice>
        <ExchangedDocument><ID>123</ID><TypeCode>380</TypeCode></ExchangedDocument>
        <SupplyChainTradeTransaction>
            <ApplicableHeaderTradeAgreement>
                <SellerTradeParty><Name>Example Parts</Name></SellerTradeParty>
                <BuyerTradeParty><Name>FoerdeRacer</Name></BuyerTradeParty>
            </ApplicableHeaderTradeAgreement>
            <ApplicableHeaderTradeSettlement>
                <InvoiceCurrencyCode>EUR</InvoiceCurrencyCode>
                <SpecifiedTradeSettlementHeaderMonetarySummation>
                    <TaxBasisTotalAmount>100.00</TaxBasisTotalAmount>
                    <TaxTotalAmount>19.00</TaxTotalAmount>
                    <GrandTotalAmount>119.00</GrandTotalAmount>
                    <DuePayableAmount>119.00</DuePayableAmount>
                </SpecifiedTradeSettlementHeaderMonetarySummation>
            </ApplicableHeaderTradeSettlement>
        </SupplyChainTradeTransaction>
    </CrossIndustryInvoice>";

    fn sample_pdf(settlement: &str, embedded: Option<(&str, &str)>) -> Vec<u8> {
        use lopdf::{Document, Object, Stream, dictionary};
        let mut doc = Document::with_version("1.7");
        let pages = doc.new_object_id();
        let font = doc.add_object(dictionary! {
            "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
        });
        let mut content = String::from("BT /F1 12 Tf 40 780 Td 20 TL ");
        for line in format!(
            "Invoice number: RE-101\nVendor: Example Parts\nBill to: FoerdeRacer\nNet amount: 100.00 EUR\nVAT: 19.00 EUR\nGrand total: 119.00 EUR\n{settlement}"
        ).lines() {
            content.push_str(&format!("({line}) Tj T* "));
        }
        content.push_str("ET");
        let stream = doc.add_object(Stream::new(dictionary! {}, content.into_bytes()));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => stream,
            "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        });
        doc.objects.insert(
            pages,
            dictionary! {
                "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1,
            }
            .into(),
        );
        let mut catalog = dictionary! { "Type" => "Catalog", "Pages" => pages };
        if let Some((layout, xml)) = embedded {
            let xml_stream = doc.add_object(Stream::new(
                dictionary! {
                    "Type" => "EmbeddedFile"
                },
                xml.as_bytes().to_vec(),
            ));
            let ef = doc.add_object(dictionary! { "F" => xml_stream });
            let key = Object::string_literal("factur-x.xml");
            let spec = doc
                .add_object(dictionary! { "Type" => "Filespec", "F" => key.clone(), "EF" => ef });
            let pairs = doc.add_object(Object::Array(vec![key, spec.into()]));
            let leaf = dictionary! { "Names" => pairs };
            match layout {
                "direct" => catalog.set("Names", dictionary! { "EmbeddedFiles" => leaf }),
                "associated" => catalog.set("AF", vec![spec.into()]),
                "page" | "broken-page" => {
                    doc.version = "2.0".into();
                    let association = if layout == "page" {
                        doc.add_object(Object::Array(vec![spec.into()]))
                    } else {
                        doc.new_object_id()
                    };
                    doc.get_object_mut(page)
                        .unwrap()
                        .as_dict_mut()
                        .unwrap()
                        .set("AF", association);
                }
                "annotation" => {
                    let annotation = dictionary! { "Subtype" => "FileAttachment", "FS" => spec };
                    doc.get_object_mut(page)
                        .unwrap()
                        .as_dict_mut()
                        .unwrap()
                        .set("Annots", vec![annotation.into()]);
                }
                "broken" => catalog.set(
                    "Names",
                    dictionary! { "EmbeddedFiles" => doc.new_object_id() },
                ),
                _ => {
                    let leaf = doc.add_object(leaf);
                    let tree = doc.add_object(dictionary! { "Kids" => vec![leaf.into()] });
                    let names = doc.add_object(dictionary! { "EmbeddedFiles" => tree });
                    catalog.set("Names", names);
                    catalog.set("AF", vec![spec.into()]);
                }
            }
        }
        let root = doc.add_object(catalog);
        doc.trailer.set("Root", root);
        let mut result = Vec::new();
        doc.save_to(&mut result).unwrap();
        result
    }

    #[test]
    fn scanned_second_page_with_or_without_letterhead_blocks_posting() {
        use super::super::decision::{History, assess, normalize_key};
        use lopdf::{Document, Stream, dictionary};
        let mut history = History::default();
        history.vendors.insert(normalize_key("Example Parts"));
        let bytes = sample_pdf("Balance due: 119.00 EUR", None);
        let first = parse_attachment("invoice.pdf", "", &bytes, "", "").0;
        assert!(assess(&first, &history).auto_add);
        let mut doc = Document::load_mem(&bytes).unwrap();
        let pages = doc
            .catalog()
            .unwrap()
            .get(b"Pages")
            .unwrap()
            .as_reference()
            .unwrap();
        let image = doc.add_object(Stream::new(
            dictionary! {
                "Type" => "XObject", "Subtype" => "Image",
                "Width" => 2, "Height" => 2, "BitsPerComponent" => 8,
                "ColorSpace" => "DeviceGray"
            },
            vec![255, 0, 0, 255],
        ));
        let font = doc.add_object(
            dictionary! { "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica" },
        );
        let contents = doc.add_object(Stream::new(
            dictionary! {},
            b"q 500 0 0 700 40 40 cm /Scan Do Q".to_vec(),
        ));
        let page = doc.add_object(dictionary! {
            "Type" => "Page", "Parent" => pages, "Contents" => contents,
            "Resources" => dictionary! { "XObject" => dictionary! { "Scan" => image }, "Font" => dictionary! { "F1" => font } },
            "MediaBox" => vec![0.into(), 0.into(), 595.into(), 842.into()],
        });
        let tree = doc.get_object_mut(pages).unwrap().as_dict_mut().unwrap();
        tree.get_mut(b"Kids")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .push(page.into());
        tree.set("Count", 2);
        let mut pdf = Vec::new();
        doc.save_to(&mut pdf).unwrap();
        let (fields, _) = parse_attachment("invoice.pdf", "", &pdf, "", "");
        assert!(fields.incomplete_text || fields.scanned);
        assert_eq!(fields.payable_cents(), None);
        assert!(!assess(&fields, &history).auto_add);
        for (transform, blocked) in [("500 0 0 700 40 40", true), ("60 0 0 25 40 40", false)] {
            let mut with_header = doc.clone();
            let content = format!(
                "BT /F1 12 Tf 40 780 Td (Example Parts GmbH) Tj ET q {transform} cm /Scan Do Q"
            );
            with_header.objects.insert(
                contents,
                Stream::new(dictionary! {}, content.into_bytes()).into(),
            );
            let mut pdf = Vec::new();
            with_header.save_to(&mut pdf).unwrap();
            let (fields, text) = parse_attachment("invoice.pdf", "", &pdf, "", "");
            assert!(text.contains("Example Parts GmbH"), "{text}");
            assert_eq!(fields.incomplete_text, blocked);
            assert_eq!(assess(&fields, &history).auto_add, !blocked);
        }
    }

    #[test]
    fn disguised_page_settlement_cannot_hide_beside_a_valid_invoice() {
        use super::super::decision::{History, assess, normalize_key};
        use lopdf::{Document, Object, Stream, dictionary};
        let mut history = History::default();
        history.vendors.insert(normalize_key("Example Parts"));
        let invoice = CII;
        let bytes = sample_pdf("Balance due: 119.00 EUR", Some(("direct", invoice)));
        let first = parse_attachment("invoice.pdf", "", &bytes, "", "").0;
        assert!(assess(&first, &history).auto_add);
        for extra in [invoice.replace("380", "261").into_bytes(), vec![0xff, 0x00]] {
            let mut doc = Document::load_mem(&bytes).unwrap();
            let page = doc.get_pages()[&1];
            let stream = doc.add_object(Stream::new(
                dictionary! {
                    "Type" => "EmbeddedFile", "Subtype" => "application/octet-stream"
                },
                extra,
            ));
            let spec = doc.add_object(dictionary! {
                "Type" => "Filespec", "F" => Object::string_literal("settlement.dat"),
                "EF" => dictionary! { "F" => stream }
            });
            doc.get_object_mut(page)
                .unwrap()
                .as_dict_mut()
                .unwrap()
                .set("AF", vec![spec.into()]);
            let mut pdf = Vec::new();
            doc.save_to(&mut pdf).unwrap();
            let fields = parse_attachment("invoice.pdf", "", &pdf, "Invoice", "").0;
            assert!(fields.scanned);
            assert!(!assess(&fields, &history).auto_add);
        }
    }

    #[test]
    fn pdf_attachment_references_cannot_hide_credit_notes_or_invalid_xml() {
        let xml = "<CrossIndustryInvoice><ExchangedDocument><TypeCode>261</TypeCode></ExchangedDocument></CrossIndustryInvoice>";
        for layout in [
            "direct",
            "indirect",
            "associated",
            "page",
            "annotation",
            "broken",
            "broken-page",
        ] {
            let pdf = sample_pdf("Balance due: 119.00 EUR", Some((layout, xml)));
            let (f, _) = parse_attachment("invoice.pdf", "", &pdf, "Invoice", "");
            if layout.starts_with("broken") {
                assert!(f.scanned);
            } else {
                assert_eq!(f.kind, DocumentKind::CreditNote, "{layout}");
                assert!(f.structured);
            }
            assert!(f.gross_cents.is_none());
        }
        let pdf = sample_pdf("", Some(("indirect", "<broken>")));
        let (f, _) = parse_attachment("invoice.pdf", "", &pdf, "", "");
        assert!(f.scanned && f.gross_cents.is_none());
    }

    #[test]
    fn prepaid_pdf_uses_only_a_reconciled_positive_balance() {
        use super::super::decision::{History, assess, normalize_key};
        let mut history = History::default();
        history.vendors.insert(normalize_key("Example Parts"));
        for (settlement, due, auto) in [
            (
                "Payments to date: 100.00 EUR\nAmount left to pay: 19.00 EUR",
                Some(1900),
                true,
            ),
            (
                "Payments to date: 119.00 EUR\nAmount left to pay: 0.00 EUR",
                Some(0),
                false,
            ),
            ("Amount left to pay: 19.00 EUR", Some(1900), false),
            (
                "Prior remittances: 100.00 EUR\nStill owed: 19.00 EUR",
                None,
                false,
            ),
            ("", None, false),
            ("Balance due: 119.00 EUR", Some(11900), true),
            (
                "Prepaid: 100.00 EUR\nBalance due: 19.00 EUR",
                Some(1900),
                true,
            ),
            (
                "Bereits gezahlt: 100,00 EUR\nRestbetrag: 19,00 EUR",
                Some(1900),
                true,
            ),
            (
                "Amount paid: 119.00 EUR\nAmount due: 0.00 EUR",
                Some(0),
                false,
            ),
            ("Amount due: 19.00 EUR", Some(1900), false),
            (
                "Deposit: 100.00 EUR\nBalance due: 20.00 EUR",
                Some(2000),
                false,
            ),
            (
                "Prepaid: 100.00 USD\nBalance due: 19.00 EUR",
                Some(1900),
                false,
            ),
            ("Paid in full", None, false),
            ("Anzahlung: 100 EUR", None, false),
            ("Amount due: unknown", None, false),
        ] {
            let pdf = sample_pdf(settlement, None);
            let (f, text) = parse_attachment("doc.pdf", "application/pdf", &pdf, "", "");
            assert_eq!(f.gross_cents, Some(11900), "{text}");
            assert_eq!(f.due_payable_cents, due, "{text}");
            let result = assess(&f, &history);
            assert_eq!(result.auto_add, auto, "{text}: {:?}", result.checks);
            if auto {
                assert_eq!(f.payable_cents(), due);
            } else if due.is_none() {
                assert_eq!(f.payable_cents(), None);
            }
        }
    }

    #[test]
    fn incomplete_text_cannot_post_even_if_the_first_page_balances() {
        use super::super::decision::{History, assess, normalize_key};
        let mut history = History::default();
        history.vendors.insert(normalize_key("Example Parts"));
        let summary = "Invoice number: RE-101\nVendor: Example Parts\nBill to: FoerdeRacer\nNet amount: 100.00 EUR\nVAT: 19.00 EUR\nGrand total: 119.00 EUR\nBalance due: 119.00 EUR\n";
        assert!(assess(&extracted_text(summary, "", "").0, &history).auto_add);
        for padding in ["x".repeat(200_001), "line\n".repeat(501)] {
            let text = format!("{summary}{padding}\nPrepaid: 100.00 EUR\nBalance due: 19.00 EUR");
            let (fields, _) = extracted_text(&text, "", "");
            assert!(fields.incomplete_text);
            assert_eq!(fields.payable_cents(), None);
            assert!(!assess(&fields, &history).auto_add);
        }
    }

    #[test]
    fn parses_ubl_invoice_fields() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <Invoice xmlns="urn:oasis:names:specification:ubl:schema:xsd:Invoice-2">
          <InvoiceTypeCode>380</InvoiceTypeCode>
          <cbc:ID xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2">RE-2026-0815</cbc:ID>
          <cbc:IssueDate xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2">2026-12-01</cbc:IssueDate>
          <cbc:DueDate xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2">2026-12-15</cbc:DueDate>
          <cac:AccountingSupplierParty xmlns:cac="urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2">
            <cac:Party><cac:PartyLegalEntity><cbc:RegistrationName xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2">Example Parts GmbH</cbc:RegistrationName></cac:PartyLegalEntity></cac:Party>
          </cac:AccountingSupplierParty>
          <TaxTotal><TaxAmount currencyID="EUR">38.00</TaxAmount></TaxTotal>
          <cac:LegalMonetaryTotal xmlns:cac="urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2">
            <cbc:TaxExclusiveAmount xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2" currencyID="EUR">200.00</cbc:TaxExclusiveAmount>
            <cbc:PayableAmount xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2" currencyID="EUR">238.00</cbc:PayableAmount>
          </cac:LegalMonetaryTotal>
          <cac:PaymentMeans xmlns:cac="urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2">
            <cac:PayeeFinancialAccount><cbc:ID xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2">DE89370400440532013000</cbc:ID></cac:PayeeFinancialAccount>
          </cac:PaymentMeans>
        </Invoice>"#;
        let (f, _) = parse_attachment("xrechnung.xml", "application/xml", xml.as_bytes(), "", "");
        assert!(f.structured);
        assert_eq!(f.kind, DocumentKind::Invoice);
        assert_eq!(f.invoice_number.as_deref(), Some("RE-2026-0815"));
        assert_eq!(f.vendor.as_deref(), Some("Example Parts GmbH"));
        assert_eq!(f.gross_cents, Some(23800));
        assert_eq!(f.net_cents, Some(20000));
        assert_eq!(f.vat_cents, Some(3800));
        assert_eq!(f.currency.as_deref(), Some("EUR"));
        assert_eq!(f.iban.as_deref(), Some("DE89370400440532013000"));
        assert_eq!(f.due_date.as_deref(), Some("2026-12-15"));
    }

    #[test]
    fn parses_cii_invoice_with_seller_buyer_and_tax_basis() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <rsm:CrossIndustryInvoice xmlns:rsm="urn:un:unece:uncefact:data:standard:CrossIndustryInvoice:100"
          xmlns:ram="urn:un:unece:uncefact:data:standard:ReusableAggregateBusinessInformationEntity:100"
          xmlns:udt="urn:un:unece:uncefact:data:standard:UnqualifiedDataType:100">
          <rsm:ExchangedDocumentContext><ram:BusinessProcessSpecifiedDocumentContextParameter>
            <ram:ID>urn:fdc:pep-pol.eu:2017:poacc:billing:01:1.0</ram:ID>
          </ram:BusinessProcessSpecifiedDocumentContextParameter></rsm:ExchangedDocumentContext>
          <rsm:ExchangedDocument><ram:ID>53632701</ram:ID><ram:TypeCode>380</ram:TypeCode>
            <ram:IssueDateTime><udt:DateTimeString format="102">20261201</udt:DateTimeString></ram:IssueDateTime>
          </rsm:ExchangedDocument>
          <rsm:SupplyChainTradeTransaction>
            <ram:ApplicableHeaderTradeAgreement>
              <ram:SellerTradeParty><ram:Name>Example Parts GmbH</ram:Name></ram:SellerTradeParty>
              <ram:BuyerTradeParty><ram:Name>FördeRacer HAW Kiel</ram:Name></ram:BuyerTradeParty>
            </ram:ApplicableHeaderTradeAgreement>
            <ram:ApplicableHeaderTradeSettlement>
              <ram:InvoiceCurrencyCode>EUR</ram:InvoiceCurrencyCode>
              <ram:SpecifiedTradeSettlementHeaderMonetarySummation>
                <ram:TaxBasisTotalAmount>200.00</ram:TaxBasisTotalAmount>
                <ram:TaxTotalAmount currencyID="EUR">38.00</ram:TaxTotalAmount>
                <ram:GrandTotalAmount>238.00</ram:GrandTotalAmount>
              </ram:SpecifiedTradeSettlementHeaderMonetarySummation>
            </ram:ApplicableHeaderTradeSettlement>
          </rsm:SupplyChainTradeTransaction>
        </rsm:CrossIndustryInvoice>"#;
        let (f, _) = parse_attachment("xrechnung.xml", "application/xml", xml.as_bytes(), "", "");
        assert!(f.structured);
        assert_eq!(f.kind, DocumentKind::Invoice);
        assert_eq!(f.invoice_number.as_deref(), Some("53632701"));
        assert_eq!(f.vendor.as_deref(), Some("Example Parts GmbH"));
        assert_eq!(f.recipient.as_deref(), Some("FördeRacer HAW Kiel"));
        assert_eq!(f.net_cents, Some(20000));
        assert_eq!(f.vat_cents, Some(3800));
        assert_eq!(f.gross_cents, Some(23800));
        assert_eq!(f.issue_date.as_deref(), Some("2026-12-01"));
        assert_eq!(parse_cents("-12.50"), Some(-1250));

        let conflicting = xml.replace("InvoiceCurrencyCode>EUR", "InvoiceCurrencyCode>USD");
        let (f, _) = parse_attachment(
            "xrechnung.xml",
            "application/xml",
            conflicting.as_bytes(),
            "",
            "",
        );
        assert!(f.currency_mismatch);

        let prepaid_xml = xml.replace(
            "<ram:GrandTotalAmount>238.00</ram:GrandTotalAmount>",
            "<ram:GrandTotalAmount>238.00</ram:GrandTotalAmount><ram:PrepaidAmount>10.00</ram:PrepaidAmount>",
        );
        let (f, _) = parse_attachment(
            "xrechnung.xml",
            "application/xml",
            prepaid_xml.as_bytes(),
            "",
            "",
        );
        assert_eq!(f.gross_cents, Some(23800));
        assert_eq!(f.prepaid_cents, Some(1000));
        assert!(!f.currency_mismatch);

        let en16931 = prepaid_xml
            .replace("<ram:PrepaidAmount>10.00</ram:PrepaidAmount>", "")
            .replace(
                "<ram:GrandTotalAmount>238.00</ram:GrandTotalAmount>",
                "<ram:GrandTotalAmount>238.00</ram:GrandTotalAmount><ram:TotalPrepaidAmount>10.00</ram:TotalPrepaidAmount><ram:DuePayableAmount>228.00</ram:DuePayableAmount>",
            );
        let (f, _) = parse_attachment(
            "xrechnung.xml",
            "application/xml",
            en16931.as_bytes(),
            "",
            "",
        );
        assert_eq!(f.gross_cents, Some(23800));
        assert_eq!(f.prepaid_cents, Some(1000));
        assert_eq!(f.due_payable_cents, Some(22800));
        assert_eq!(parse_xml_cents("10"), Some(1000));
        assert_eq!(parse_xml_cents("228"), Some(22800));
        assert_eq!(parse_xml_cents("10.5"), Some(1050));
        let rounded_cii = xml
            .replace(
                "<ram:GrandTotalAmount>238.00</ram:GrandTotalAmount>",
                "<ram:GrandTotalAmount>238.00</ram:GrandTotalAmount><ram:TotalPrepaidAmount>10.00</ram:TotalPrepaidAmount><ram:RoundingAmount>0.50</ram:RoundingAmount><ram:DuePayableAmount>228.50</ram:DuePayableAmount>",
            );
        let (f, _) = parse_attachment(
            "xrechnung.xml",
            "application/xml",
            rounded_cii.as_bytes(),
            "",
            "",
        );
        assert_eq!(f.gross_cents, Some(23800));
        assert_eq!(f.prepaid_cents, Some(1000));
        assert_eq!(f.payable_rounding_cents, Some(50));
        assert_eq!(f.due_payable_cents, Some(22850));
        let checks =
            super::super::decision::assess(&f, &super::super::decision::History::default()).checks;
        for name in ["Math check", "Payable balance"] {
            assert!(
                checks
                    .iter()
                    .any(|c| c.name == name && c.status == super::super::review::CheckStatus::Pass),
                "{name}: {checks:?}"
            );
        }
        let (f, _) = parse_attachment(
            "invoice.pdf",
            "application/pdf",
            "Gesamtbetrag 2 Positionen: 238.00 EUR".as_bytes(),
            "",
            "sales@example.org",
        );
        assert_eq!(f.gross_cents, Some(23800));
        for line in [
            "AMOUNT DUE 238.00 EUR",
            "Gesamtbetrag 238 EUR",
            "Gesamtbetrag EUR 238",
            "Gesamtbetrag 238 \u{20ac}",
        ] {
            let (f, _) = parse_attachment(
                "invoice.pdf",
                "application/pdf",
                line.as_bytes(),
                "",
                "sales@example.org",
            );
            assert_eq!(f.gross_cents, Some(23800), "{line}");
            assert_eq!(f.currency.as_deref(), Some("EUR"), "{line}");
        }
    }

    #[test]
    fn billing_reference_alone_is_not_a_recipient_and_signed_totals_stay_negative() {
        for value in [
            "-119 EUR",
            "EUR -119",
            "−119.00 EUR",
            "(119.00 EUR)",
            "- EUR 119",
            "119 EUR-",
        ] {
            let line = format!("Gesamtbetrag: {value}");
            assert_eq!(
                find_amount(&line, &["gesamtbetrag"]).0,
                Some(-11900),
                "{value}"
            );
        }
        let text = "Bezug: Rechnung für FördeRacer vom 01.12.2026\nGesamtbetrag: -119.00 EUR\nNettobetrag: -100.00 EUR\nUmsatzsteuer: -19.00 EUR";
        let (f, _) = parse_attachment(
            "invoice.pdf",
            "application/pdf",
            text.as_bytes(),
            "",
            "sales@example.org",
        );
        assert_eq!(f.recipient, None);
        assert_eq!(f.gross_cents, Some(-11900));
        assert_eq!(f.net_cents, Some(-10000));
        assert_eq!(f.vat_cents, Some(-1900));

        let billed = "Rechnungsadresse: FördeRacer HAW Kiel\nGesamtbetrag: 119.00 EUR";
        let (f, _) = parse_attachment(
            "invoice.pdf",
            "application/pdf",
            billed.as_bytes(),
            "",
            "sales@example.org",
        );
        assert_eq!(f.recipient.as_deref(), Some("FördeRacer"));

        let prefixed = "Rechnungsadresse: FördeRacer\nGesamtbetrag: -EUR 119.00\nNettobetrag: -EUR 100.00\nUmsatzsteuer: -EUR 19.00";
        let (f, _) = parse_attachment(
            "invoice.pdf",
            "application/pdf",
            prefixed.as_bytes(),
            "",
            "sales@example.org",
        );
        assert_eq!(f.gross_cents, Some(-11900));
        assert_eq!(f.net_cents, Some(-10000));

        let mixed = "Rechnungsadresse: FördeRacer\nNettobetrag: 100.00 EUR\nUmsatzsteuer: 19.00 USD\nGesamtbetrag: 119.00 EUR";
        let (f, _) = parse_attachment(
            "invoice.pdf",
            "application/pdf",
            mixed.as_bytes(),
            "",
            "sales@example.org",
        );
        assert!(f.currency_mismatch);

        // EUR net/VAT in the PDF, USD gross in the email body must not be merged silently.
        let pdf = "Nettobetrag: 100.00 EUR\nUmsatzsteuer: 19.00 EUR";
        let (f, _) = parse_attachment(
            "invoice.pdf",
            "application/pdf",
            pdf.as_bytes(),
            "Rechnungsadresse: F?rdeRacer\nGesamtbetrag: 119.00 USD",
            "sales@example.org",
        );
        assert!(f.currency_mismatch);
        assert!(
            !super::super::decision::assess(&f, &super::super::decision::History::default())
                .auto_add
        );
    }

    #[test]
    fn settlement_must_be_unique_and_in_the_document_header() {
        use super::super::decision::{History, assess, normalize_key};
        let mut history = History::default();
        history.vendors.insert(normalize_key("Example Parts"));
        let ubl = "<Invoice><ID>123</ID><InvoiceTypeCode>380</InvoiceTypeCode>
            <DocumentCurrencyCode>EUR</DocumentCurrencyCode>
            <AccountingSupplierParty><RegistrationName>Example Parts</RegistrationName></AccountingSupplierParty>
            <AccountingCustomerParty><RegistrationName>FoerdeRacer</RegistrationName></AccountingCustomerParty>
            <TaxTotal><TaxAmount>19.00</TaxAmount></TaxTotal>
            <LegalMonetaryTotal><TaxExclusiveAmount>100.00</TaxExclusiveAmount>
                <TaxInclusiveAmount>119.00</TaxInclusiveAmount><PayableAmount>119.00</PayableAmount>
            </LegalMonetaryTotal></Invoice>";
        for (xml, tag) in [(CII, "DuePayableAmount"), (ubl, "PayableAmount")] {
            assert!(assess(&from_xml(xml), &history).auto_add);
            let due = format!("<{tag}>119.00</{tag}>");
            let zero = format!("<{tag}>0.00</{tag}>");
            for replacement in [
                format!("{due}{zero}"),
                format!("{zero}{due}"),
                format!("<Extension>{due}</Extension>"),
                format!("{due}<Extension>{zero}</Extension>"),
                format!(
                    "{due}<PrepaidAmount>0</PrepaidAmount><TotalPrepaidAmount>119</TotalPrepaidAmount>"
                ),
                String::new(),
            ] {
                let f = from_xml(&xml.replace(&due, &replacement));
                assert!(f.ambiguous_balance, "{replacement}");
                assert_eq!(f.payable_cents(), None);
                assert!(!assess(&f, &history).auto_add);
            }
        }
    }

    #[test]
    fn structured_types_and_signed_totals_gate_posting_for_known_suppliers() {
        use super::super::decision::{History, assess, normalize_key};
        let mut history = History::default();
        history.vendors.insert(normalize_key("Example Parts"));
        let xml = CII;
        let verify = |text: &str| {
            let (f, _) = parse_attachment(
                "doc.xml",
                "application/xml",
                text.as_bytes(),
                "Invoice total 119.00 EUR",
                "",
            );
            assess(&f, &history).auto_add
        };
        assert!(verify(xml));
        for code in ["261", "381", "999", "384", ""] {
            assert!(!verify(&xml.replace("380", code)));
            let ubl = format!("<Invoice><InvoiceTypeCode>{code}</InvoiceTypeCode></Invoice>");
            assert_ne!(from_xml(&ubl).kind, DocumentKind::Invoice);
        }
        assert_eq!(
            from_xml(&xml.replace("380", "261")).kind,
            DocumentKind::CreditNote
        );
        assert!(!verify(&xml.replace("<TypeCode>380</TypeCode>", "")));
        assert!(!verify(
            &xml.replace("</TypeCode>", "</TypeCode><TypeCode>261</TypeCode>")
        ));
        for prefix in ["EUR -", "--", "- ", "+-", "USD ", "-"] {
            let invalid = xml
                .replace(">100.00", &format!(">{prefix}100.00"))
                .replace(">19.00", &format!(">{prefix}19.00"))
                .replace(">119.00", &format!(">{prefix}119.00"));
            assert!(!verify(&invalid), "{prefix}");
        }
        assert_eq!(parse_xml_cents("-119.00"), Some(-11900));
        assert_eq!(parse_xml_cents("+119.00"), Some(11900));
        assert_eq!(parse_xml_cents("EUR -119.00"), None);
        assert!(!verify(&xml.replace("119.00", "119.00<!-- split -->1")));
    }

    #[test]
    fn unrepresentable_ubl_amounts_cannot_be_replaced_by_email_totals() {
        for values in [
            "<TaxExclusiveAmount>92233720368547758.07</TaxExclusiveAmount><TaxAmount>1</TaxAmount>",
            "<PayableAmount>92233720368547758.07</PayableAmount><PrepaidAmount>1</PrepaidAmount>",
            "<TaxExclusiveAmount>1</TaxExclusiveAmount><TaxAmount>0</TaxAmount><TaxInclusiveAmount>92233720368547758.08</TaxInclusiveAmount>",
        ] {
            let xml = format!(
                "<Invoice><DocumentCurrencyCode>EUR</DocumentCurrencyCode>{values}</Invoice>"
            );
            let (f, _) = parse_attachment(
                "a.xml",
                "application/xml",
                xml.as_bytes(),
                "Total 1.00 EUR",
                "",
            );
            assert!(f.structured);
            assert_eq!(f.gross_cents, None);
        }
    }

    #[test]
    fn parses_ubl_prepayment_and_rounding() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <Invoice xmlns="urn:oasis:names:specification:ubl:schema:xsd:Invoice-2">
          <cbc:ID xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2">RE-UB-1</cbc:ID>
          <TaxTotal><TaxAmount currencyID="EUR">38</TaxAmount></TaxTotal>
          <cac:LegalMonetaryTotal xmlns:cac="urn:oasis:names:specification:ubl:schema:xsd:CommonAggregateComponents-2">
            <cbc:TaxExclusiveAmount xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2" currencyID="EUR">200</cbc:TaxExclusiveAmount>
            <cbc:PayableRoundingAmount xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2" currencyID="EUR">0.5</cbc:PayableRoundingAmount>
            <cbc:PrepaidAmount xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2" currencyID="EUR">10</cbc:PrepaidAmount>
            <cbc:PayableAmount xmlns:cbc="urn:oasis:names:specification:ubl:schema:xsd:CommonBasicComponents-2" currencyID="EUR">228.5</cbc:PayableAmount>
          </cac:LegalMonetaryTotal>
        </Invoice>"#;
        let mixed = xml.replace("</cac:LegalMonetaryTotal>", r#"<TaxInclusiveAmount currencyID="USD">238.00</TaxInclusiveAmount></cac:LegalMonetaryTotal>"#);
        let (conflict, _) =
            parse_attachment("ubl.xml", "application/xml", mixed.as_bytes(), "", "");
        assert!(conflict.currency_mismatch);
        assert!(!super::super::decision::assess(&conflict, &Default::default()).auto_add);
        let (f, _) = parse_attachment("ubl.xml", "application/xml", xml.as_bytes(), "", "");
        assert_eq!(f.net_cents, Some(20000));
        assert_eq!(f.vat_cents, Some(3800));
        assert_eq!(f.payable_rounding_cents, Some(50));
        assert_eq!(f.prepaid_cents, Some(1000));
        assert_eq!(f.due_payable_cents, Some(22850));
        assert_eq!(f.gross_cents, Some(23800));
        assert!(!f.currency_mismatch);
        let checks =
            super::super::decision::assess(&f, &super::super::decision::History::default()).checks;
        for name in ["Math check", "Payable balance"] {
            assert!(
                checks.iter().any(|c| {
                    c.name == name && c.status == super::super::review::CheckStatus::Pass
                }),
                "{name} missing or not passing: {checks:?}"
            );
        }
    }

    #[test]
    fn parses_german_invoice_text_and_not_quotations() {
        let text = "Aussteller: Nordic GmbH\nRechnungsnummer: RE-4711\nRechnungsdatum: 03.12.2026\nZahlbar bis: 17.12.2026\nNettobetrag: 1.234,56 €\nUmsatzsteuer 19 %: 234,57 €\nGesamtbetrag: 1.469,13 €\nIBAN: DE89370400440532013000\nRechnungsadresse: FördeRacer";
        let (f, _) = parse_attachment(
            "invoice.pdf",
            "application/pdf",
            text.as_bytes(),
            "",
            "billing@nordic.example",
        );
        assert_eq!(f.kind, DocumentKind::Invoice);
        assert_eq!(f.invoice_number.as_deref(), Some("RE-4711"));
        assert_eq!(f.gross_cents, Some(146913));
        assert_eq!(f.net_cents, Some(123456));
        assert_eq!(f.vat_cents, Some(23457));
        assert_eq!(f.currency.as_deref(), Some("EUR"));
        assert_eq!(f.due_date.as_deref(), Some("2026-12-17"));
        assert_eq!(f.recipient.as_deref(), Some("FördeRacer"));

        let quote = "Angebot Nr. 12\nGesamtbetrag: 100,00 €";
        assert_eq!(
            find_invoice_number("Rechnungs Nr: RE-123456-789"),
            Some("RE-123456-789".into())
        );
        assert_eq!(
            find_invoice_number("Rechnungsnummer 0003624001Bestellnummer 42"),
            Some("0003624001".into())
        );
        assert_eq!(classify_document(quote), DocumentKind::Quotation);
        let totals = "Subtotal                     €63.90\nVAT                   €13.95\nTotal                     €77.85";
        let (f, _) = parse_attachment(
            "invoice.pdf",
            "application/pdf",
            totals.as_bytes(),
            "",
            "sales@easy.example",
        );
        assert_eq!(f.gross_cents, Some(7785));
        assert_eq!(f.net_cents, Some(6390));
        assert_eq!(f.vat_cents, Some(1395));
        assert_eq!(parse_cents("1.234,56"), Some(123456));
        assert_eq!(parse_cents("1,234.56"), Some(123456));
        assert_eq!(parse_cents("238.00"), Some(23800));
    }
}
