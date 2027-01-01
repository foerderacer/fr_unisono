//! Read-only Exchange Web Services. Only request Inbox changes and message
//! properties. GetItem returns attachment metadata without attachment bytes.
use std::time::Duration;

use curl::easy::{Auth, Easy, List};
use quick_xml::escape::escape;
use roxmltree::{Document, Node};
use url::Url;

use super::{MailLogin, Message};

pub(super) const NETWORK: &str =
    "Couldn't reach Exchange securely. Check the server and your network.";
const TIMEOUT: &str = "Exchange took too long to respond. Try again later.";
const TEMPORARY: &str = "Exchange couldn't complete the mailbox check. Try again later.";

pub(super) fn retryable(problem: &str) -> bool {
    matches!(problem, NETWORK | TIMEOUT | TEMPORARY)
}
const UNSUPPORTED: &str =
    "This installation can't use Exchange sign-in. Please update the desktop app.";
const INVALID: &str = "Exchange didn't return the expected mailbox data. Check the mail server.";
const OVERSIZED: &str =
    "The mailbox response was too large to process. The last completed batch is saved.";
pub(super) const AUTH: &str = "Exchange declined access. Check the login and ask your IT team if this mailbox allows Exchange Web Services.";
const LIMIT: usize = 16 * 1024 * 1024;
const ATTACHMENT_LIMIT: usize = 20 * 1024 * 1024;

type Result<T> = std::result::Result<T, &'static str>;

pub(super) struct Page {
    pub cursor: String,
    pub more: bool,
    pub messages: Vec<Message>,
}

pub(super) fn origin(raw: &str) -> Result<String> {
    let bad = "Enter the secure webmail address starting with https:// and without a path.";
    let url = Url::parse(raw.trim()).map_err(|_| bad)?;
    if url.scheme() != "https"
        || url.domain().is_none()
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/"
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(bad);
    }
    Ok(url.origin().ascii_serialization())
}

fn client(login: &MailLogin) -> std::result::Result<Easy, curl::Error> {
    let mut conn = Easy::new();
    conn.url(&format!("{}/EWS/Exchange.asmx", login.server))?;
    conn.timeout(Duration::from_secs(45))?;
    conn.connect_timeout(Duration::from_secs(12))?;
    conn.follow_location(false)?;
    conn.http_auth(Auth::new().ntlm(true))?;
    conn.username(&login.username)?;
    conn.password(&login.password)?;
    Ok(conn)
}

fn transport_error(error: curl::Error) -> &'static str {
    if error.is_login_denied() || error.is_remote_access_denied() {
        AUTH
    } else if error.is_peer_failed_verification() || error.is_ssl_certproblem() {
        "The mail server's identity couldn't be verified. Check the address with your IT team."
    } else if error.is_operation_timedout() {
        TIMEOUT
    } else if error.is_write_error() {
        OVERSIZED
    } else {
        NETWORK
    }
}

fn request(conn: &mut Easy, action: &str, content: &str) -> Result<String> {
    let envelope = format!(
        r#"<s:Envelope xmlns:s="http://schemas.xmlsoap.org/soap/envelope/"
        xmlns:m="http://schemas.microsoft.com/exchange/services/2006/messages"
        xmlns:t="http://schemas.microsoft.com/exchange/services/2006/types">
        <s:Header><t:RequestServerVersion Version="Exchange2013"/></s:Header>
        <s:Body><m:{action}>{content}</m:{action}></s:Body></s:Envelope>"#
    );
    let mut headers = List::new();
    headers
        .append("Content-Type: text/xml; charset=utf-8")
        .map_err(|_| NETWORK)?;
    headers
        .append(&format!(
            "SOAPAction: \"http://schemas.microsoft.com/exchange/services/2006/messages/{action}\""
        ))
        .map_err(|_| NETWORK)?;
    conn.http_headers(headers).map_err(|_| NETWORK)?;
    conn.post_fields_copy(envelope.as_bytes())
        .map_err(|_| NETWORK)?;
    let mut body = Vec::new();
    {
        let mut transfer = conn.transfer();
        transfer
            .write_function(|chunk| {
                if body.len() + chunk.len() > LIMIT {
                    return Ok(0);
                }
                body.extend_from_slice(chunk);
                Ok(chunk.len())
            })
            .map_err(|_| NETWORK)?;
        transfer.perform().map_err(transport_error)?;
    }
    match conn.response_code().map_err(|_| NETWORK)? {
        200 => String::from_utf8(body).map_err(|_| INVALID),
        401 | 403 => Err(AUTH),
        408 | 425 | 429 | 500..=599 => Err(TEMPORARY),
        _ => Err(INVALID),
    }
}

pub(super) fn read(login: &MailLogin, cursor: &str) -> Result<Page> {
    if !curl::Version::get().feature_ntlm() {
        return Err(UNSUPPORTED);
    }
    let mut conn = client(login).map_err(|_| UNSUPPORTED)?;
    read_page(cursor, &mut |action, content| {
        request(&mut conn, action, content)
    })
}

/// Download one file attachment by its Exchange attachment id. Read-only.
pub(super) fn attachment(login: &MailLogin, id: &str) -> Result<Vec<u8>> {
    if !curl::Version::get().feature_ntlm() {
        return Err(UNSUPPORTED);
    }
    if id.is_empty() || id.len() > 4096 {
        return Err(INVALID);
    }
    let mut conn = client(login).map_err(|_| UNSUPPORTED)?;
    let xml = request(
        &mut conn,
        "GetAttachment",
        &format!(
            r#"<m:AttachmentIds><t:AttachmentId Id="{}"/></m:AttachmentIds>"#,
            escape(id)
        ),
    )?;
    let doc = Document::parse(&xml).map_err(|_| INVALID)?;
    let result = doc
        .descendants()
        .find(|n| n.has_tag_name("GetAttachmentResponseMessage"))
        .ok_or(INVALID)?;
    check(result)?;
    let content = result
        .descendants()
        .find(|n| n.has_tag_name("Content"))
        .and_then(|n| n.text())
        .ok_or(INVALID)?;
    let bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, content.trim())
        .map_err(|_| INVALID)?;
    if bytes.len() > ATTACHMENT_LIMIT {
        return Err("The invoice attachment is too large to inspect.");
    }
    Ok(bytes)
}

fn read_page(cursor: &str, send: &mut dyn FnMut(&str, &str) -> Result<String>) -> Result<Page> {
    let state = if cursor.is_empty() {
        String::new()
    } else {
        format!("<m:SyncState>{}</m:SyncState>", escape(cursor))
    };
    let changes = send(
        "SyncFolderItems",
        &format!(
            r#"
        <m:ItemShape><t:BaseShape>IdOnly</t:BaseShape></m:ItemShape>
        <m:SyncFolderId><t:DistinguishedFolderId Id="inbox"/></m:SyncFolderId>
        {state}<m:MaxChangesReturned>40</m:MaxChangesReturned>"#
        ),
    )?;
    let doc = Document::parse(&changes).map_err(|_| INVALID)?;
    let result = doc
        .descendants()
        .find(|n| n.has_tag_name("SyncFolderItemsResponseMessage"))
        .ok_or(INVALID)?;
    if field(result, "ResponseCode") == "ErrorInvalidSyncStateData" && !cursor.is_empty() {
        // A fresh sync replays the Inbox. The review table deduplicates replayed IDs.
        return read_page("", send);
    }
    check(result)?;
    let next = field(result, "SyncState");
    let more = match field(result, "IncludesLastItemInRange") {
        "true" => false,
        "false" => true,
        _ => return Err(INVALID),
    };
    if next.is_empty() || (more && cursor == next) {
        return Err(INVALID);
    }
    let changes = child(result, "Changes").ok_or(INVALID)?;
    let mut ids = Vec::new();
    for change in changes
        .children()
        .filter(|n| n.has_tag_name("Create") || n.has_tag_name("Update"))
    {
        if let Some(message) = child(change, "Message") {
            let id = child(message, "ItemId")
                .and_then(|n| n.attribute("Id"))
                .ok_or(INVALID)?;
            ids.push(format!(r#"<t:ItemId Id="{}"/>"#, escape(id)));
        }
    }
    let messages = get_item(send, &ids)?;
    Ok(Page {
        cursor: next.into(),
        more,
        messages,
    })
}

/// Read a single already-known Inbox item (used for candidates saved before
/// attachment metadata was cached locally).
pub(super) fn message(login: &MailLogin, item_id: &str) -> Result<Message> {
    if item_id.is_empty() || item_id.len() > 4096 {
        return Err(INVALID);
    }
    if !curl::Version::get().feature_ntlm() {
        return Err(UNSUPPORTED);
    }
    let mut conn = client(login).map_err(|_| UNSUPPORTED)?;
    let wrapped = format!(r#"<t:ItemId Id="{}"/>"#, escape(item_id));
    let messages = get_item(
        &mut |action, content| request(&mut conn, action, content),
        &[wrapped],
    )?;
    messages.into_iter().next().ok_or(INVALID)
}

fn get_item(
    send: &mut dyn FnMut(&str, &str) -> Result<String>,
    ids: &[String],
) -> Result<Vec<Message>> {
    let mut messages = Vec::new();
    for group in ids.chunks(10) {
        let group_expected = group.len();
        let xml = match send(
            "GetItem",
            &format!(
                r#"
            <m:ItemShape><t:BaseShape>IdOnly</t:BaseShape><t:BodyType>Text</t:BodyType>
            <t:AdditionalProperties>
            <t:FieldURI FieldURI="item:Subject"/><t:FieldURI FieldURI="message:From"/>
            <t:FieldURI FieldURI="item:DateTimeReceived"/><t:FieldURI FieldURI="item:Body"/>
            <t:FieldURI FieldURI="item:Attachments"/>
            </t:AdditionalProperties></m:ItemShape><m:ItemIds>{}</m:ItemIds>"#,
                group.concat()
            ),
        ) {
            Ok(xml) => xml,
            // Split an oversized batch so one huge message cannot stall the cursor.
            Err(err) if err == OVERSIZED && group.len() > 1 => {
                let mid = group.len() / 2;
                let mut left = get_item(send, &group[..mid])?;
                let mut right = get_item(send, &group[mid..])?;
                messages.append(&mut left);
                messages.append(&mut right);
                continue;
            }
            Err(err) if err == OVERSIZED => {
                // Keep a reviewable placeholder instead of silently dropping the message.
                let id = group[0]
                    .trim_start_matches("<t:ItemId Id=\"")
                    .trim_end_matches("\"/>")
                    .to_owned();
                messages.push(super::Message {
                    id,
                    subject: "Oversized message ? open in webmail".into(),
                    body: "This message was too large to read automatically. Open it in webmail."
                        .into(),
                    too_large: true,
                    ..Default::default()
                });
                continue;
            }
            Err(err) => return Err(err),
        };
        let repaired;
        let items = match Document::parse(&xml) {
            Ok(doc) => doc,
            Err(_) => {
                repaired = repair_control_references(&xml);
                Document::parse(&repaired).map_err(|_| INVALID)?
            }
        };
        let results = items
            .descendants()
            .filter(|n| n.has_tag_name("GetItemResponseMessage"))
            .collect::<Vec<_>>();
        if results.len() != group_expected {
            return Err(INVALID);
        }
        for item in results {
            // A message can move or disappear between the two read calls.
            if field(item, "ResponseCode") == "ErrorItemNotFound" {
                continue;
            }
            check(item)?;
            let msg = child(item, "Items")
                .and_then(|n| child(n, "Message"))
                .ok_or(INVALID)?;
            let from = child(msg, "From").and_then(|n| child(n, "Mailbox"));
            let sender = from
                .map(|n| {
                    let email = field(n, "EmailAddress");
                    if email.is_empty() {
                        field(n, "Name")
                    } else {
                        email
                    }
                })
                .unwrap_or_default();
            messages.push(Message {
                id: child(msg, "ItemId")
                    .and_then(|n| n.attribute("Id"))
                    .ok_or(INVALID)?
                    .into(),
                sender: sender.into(),
                subject: field(msg, "Subject").into(),
                received: field(msg, "DateTimeReceived").into(),
                body: field(msg, "Body").into(),
                attachments: child(msg, "Attachments")
                    .into_iter()
                    .flat_map(|n| n.children())
                    .filter(|n| n.is_element() && field(*n, "IsInline") != "true")
                    .filter_map(|n| {
                        let id = child(n, "AttachmentId")
                            .and_then(|a| a.attribute("Id"))?
                            .to_owned();
                        Some(super::Attachment {
                            id,
                            name: field(n, "Name").to_owned(),
                            content_type: field(n, "ContentType").to_owned(),
                        })
                    })
                    .collect(),
                too_large: false,
            });
        }
    }
    Ok(messages)
}

// Exchange can emit legacy mail text with numeric references to controls
// forbidden by XML 1.0. Replace only those references in a failed GetItem
// response, then require well-formed XML before advancing the checkpoint.
fn repair_control_references(xml: &str) -> String {
    let mut output = String::with_capacity(xml.len());
    let mut start = 0;
    for (offset, _) in xml.match_indices("&#") {
        let tail = &xml[offset + 2..];
        let Some(end) = tail.bytes().take(12).position(|b| b == b';') else {
            continue;
        };
        let code = &tail[..end];
        let value = match code.strip_prefix('x') {
            Some(hex) => u32::from_str_radix(hex, 16),
            None => code.parse::<u32>(),
        };
        if matches!(value, Ok(0..=8 | 11..=12 | 14..=31)) {
            output.push_str(&xml[start..offset]);
            output.push(char::REPLACEMENT_CHARACTER);
            start = offset + end + 3;
        }
    }
    output.push_str(&xml[start..]);
    output
}

fn child<'a>(node: Node<'a, '_>, name: &str) -> Option<Node<'a, 'a>> {
    node.children().find(|n| n.has_tag_name(name))
}

fn field<'a>(node: Node<'a, '_>, name: &str) -> &'a str {
    child(node, name).and_then(|n| n.text()).unwrap_or_default()
}

fn check(node: Node<'_, '_>) -> Result<()> {
    match field(node, "ResponseCode") {
        "NoError" => Ok(()),
        "ErrorServerBusy"
        | "ErrorTimeoutExpired"
        | "ErrorInternalServerTransientError"
        | "ErrorMailboxStoreUnavailable"
        | "ErrorExceededConnectionCount"
        | "ErrorExceededSubscriptionCount"
        | "ErrorConnectionFailed" => Err(TEMPORARY),
        "ErrorAccessDenied" | "ErrorImpersonateUserDenied" => Err(AUTH),
        _ => {
            Err("Exchange couldn't read the Inbox. The scan will resume from the last saved batch.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    #[test]
    fn bundled_exchange_client_supports_authentication() {
        assert!(
            curl::Version::get().feature_ntlm(),
            "Exchange requires libcurl with NTLM support"
        );
        Easy::new().http_auth(Auth::new().ntlm(true)).unwrap();
    }

    #[test]
    fn oversized_get_item_split_keeps_healthy_messages_and_flags_skipped_one() {
        let ids = [
            "<t:ItemId Id=\"m1\"/>".to_string(),
            "<t:ItemId Id=\"big\"/>".to_string(),
            "<t:ItemId Id=\"m2\"/>".to_string(),
            "<t:ItemId Id=\"m3\"/>".to_string(),
        ];
        let calls = std::cell::Cell::new(0);
        let messages = get_item(
            &mut |_, content| {
                let call = calls.get();
                calls.set(call + 1);
                if call == 0 || content.contains("Id=\"big\"") {
                    return Err(OVERSIZED);
                }
                let mut items = String::new();
                for id in ["m1", "m2", "m3"] {
                    if content.contains(&format!("Id=\"{id}\"")) {
                        items.push_str(&format!(
                            "<GetItemResponseMessage><ResponseCode>NoError</ResponseCode><Items><Message><ItemId Id=\"{id}\"/><Subject>Invoice {id}</Subject></Message></Items></GetItemResponseMessage>"
                        ));
                    }
                }
                Ok(format!("<GetItemResponse>{items}</GetItemResponse>"))
            },
            &ids,
        )
        .unwrap();
        let subjects: Vec<&str> = messages.iter().map(|m| m.subject.as_str()).collect();
        assert!(subjects.contains(&"Invoice m1"));
        assert!(subjects.contains(&"Invoice m2"));
        assert!(subjects.contains(&"Invoice m3"));
        assert!(messages.iter().any(|m| m.too_large));
    }

    #[test]
    fn repairs_only_illegal_xml_control_references() {
        let xml = "<Body>ä&#x0B;€&#1;&#x1f;&#13;&#xA;&#9;&#x20;&amp;#x1;</Body>";
        assert!(Document::parse(xml).is_err());
        let repaired = repair_control_references(xml);
        assert_eq!(repaired, "<Body>ä�€��&#13;&#xA;&#9;&#x20;&amp;#x1;</Body>");
        assert!(Document::parse(&repaired).is_ok());
        assert!(Document::parse(&repair_control_references("<Body>&#x1;</Bad>")).is_err());
    }

    #[test]
    fn only_accepts_https_origins() {
        assert_eq!(
            origin("https://mail.example.org/").unwrap(),
            "https://mail.example.org"
        );
        for bad in [
            "http://mail.example.org",
            "https://user:pw@example.org",
            "https://example.org/owa",
            "https://example.org?x=y",
        ] {
            assert!(origin(bad).is_err());
        }
    }

    #[test]
    fn syncs_inbox_without_read_filter_or_mutations() {
        let changes = r#"<m:SyncFolderItemsResponseMessage xmlns:m="m" xmlns:t="t">
            <m:ResponseCode>NoError</m:ResponseCode><m:SyncState>next</m:SyncState>
            <m:IncludesLastItemInRange>false</m:IncludesLastItemInRange>
            <m:Changes><t:Create><t:Message><t:ItemId Id="m&amp;1"/></t:Message></t:Create>
            <t:ReadFlagChange><t:ItemId Id="other"/></t:ReadFlagChange></m:Changes>
            </m:SyncFolderItemsResponseMessage>"#;
        let item = r#"<GetItemResponseMessage><ResponseCode>NoError</ResponseCode>
            <Items><Message><ItemId Id="m&amp;1"/><Subject>Parts &amp; pieces</Subject>
            <From><Mailbox><EmailAddress>parts@example.org</EmailAddress></Mailbox></From>
            <Body>Invoice attached&#xB;</Body><Attachments><FileAttachment><AttachmentId Id="att&amp;1"/><Name>Rechnung.pdf</Name>
            </FileAttachment></Attachments></Message></Items></GetItemResponseMessage>"#;
        let page = read_page("old&amp;", &mut |action, xml| match action {
            "SyncFolderItems" => {
                assert!(xml.contains(r#"Id="inbox""#) && xml.contains("old&amp;amp;"));
                assert!(!xml.contains("IsRead"));
                Ok(changes.into())
            }
            "GetItem" => {
                assert!(xml.contains("m&amp;1") && !xml.contains("other"));
                Ok(item.into())
            }
            _ => panic!("unexpected operation"),
        })
        .unwrap();
        assert!(page.more);
        assert_eq!(page.cursor, "next");
        let msg = &page.messages[0];
        assert_eq!(msg.subject, "Parts & pieces");
        assert_eq!(msg.body, "Invoice attached�");
        assert_eq!(
            msg.attachments
                .iter()
                .map(|a| a.name.as_str())
                .collect::<Vec<_>>(),
            ["Rechnung.pdf"]
        );
        assert_eq!(msg.sender, "parts@example.org");
        assert!(
            read_page("", &mut |action, _| Ok(if action == "GetItem" {
                "<Error/>"
            } else {
                changes
            }
            .into()))
            .is_err()
        );
    }
}
