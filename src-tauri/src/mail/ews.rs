//! Exchange Web Services (SOAP) transport.
//!
//! Covers what a mail client actually needs from EWS: list a folder, read item
//! bodies, send a message. Auth is Basic (on-prem Exchange) or Bearer (O365 with
//! the EWS scope). MAPI/HTTP is **not** implemented — it is a binary RPC protocol
//! and no audited Rust implementation exists; EWS is the supported Exchange path.

use quick_xml::events::Event;
use quick_xml::Reader;
use serde_json::json;

use crate::mail::imap::Credential;
use crate::mail::mime::{Outgoing, Parsed};
use crate::model::{Account, Address, Attachment, Flags};
use crate::util::now_iso;

const NS_SOAP: &str = "http://schemas.xmlsoap.org/soap/envelope/";
const NS_T: &str = "http://schemas.microsoft.com/exchange/services/2006/types";
const NS_M: &str = "http://schemas.microsoft.com/exchange/services/2006/messages";

#[derive(Debug, Default, Clone)]
pub struct EwsItem {
    pub item_id: String,
    pub subject: String,
    pub from_name: String,
    pub from_email: String,
    pub date: String,
    pub body: String,
    pub has_attachments: bool,
    pub is_read: bool,
    /// Full RFC 822 bytes when the server returned `MimeContent`.
    pub mime: Option<Vec<u8>>,
}

fn endpoint(acc: &Account) -> Result<String, String> {
    let url = acc.ews.url.trim();
    if url.is_empty() {
        return Err("该账号没有配置 EWS 地址（形如 https://mail.corp.com/EWS/Exchange.asmx）".into());
    }
    Ok(url.to_string())
}

fn envelope(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="{NS_SOAP}" xmlns:t="{NS_T}" xmlns:m="{NS_M}">
  <soap:Header><t:RequestServerVersion Version="Exchange2013"/></soap:Header>
  <soap:Body>{body}</soap:Body>
</soap:Envelope>"#
    )
}

async fn call(http: &reqwest::Client, acc: &Account, cred: &Credential, body: &str) -> Result<String, String> {
    let url = endpoint(acc)?;
    let payload = envelope(body);
    let mut req = http
        .post(&url)
        .header("Content-Type", "text/xml; charset=utf-8")
        .header("Accept", "text/xml")
        .body(payload);
    req = match cred {
        Credential::Password(p) => req.basic_auth(if acc.username.is_empty() { &acc.email } else { &acc.username }, Some(p)),
        Credential::OAuth(t) => req.bearer_auth(t),
    };

    let res = req.send().await.map_err(|e| format!("EWS 请求失败: {e}"))?;
    let status = res.status();
    let text = res.text().await.unwrap_or_default();
    if !status.is_success() {
        let detail = first_tag_text(&text, "MessageText").unwrap_or_else(|| text.chars().take(300).collect());
        return Err(format!("EWS 返回 {status}: {detail}"));
    }
    if let Some(err) = first_tag_text(&text, "MessageText") {
        if text.contains("ResponseClass=\"Error\"") || text.contains("ResponseClass='Error'") {
            return Err(format!("EWS 错误: {err}"));
        }
    }
    Ok(text)
}

fn distinguished_folder(role: &str) -> &'static str {
    match role {
        "sent" => "sentitems",
        "drafts" => "drafts",
        "trash" => "deleteditems",
        "spam" => "junkemail",
        "archive" => "archiveinbox",
        _ => "inbox",
    }
}

pub fn find_items_body(role: &str, limit: u32) -> String {
    let folder = distinguished_folder(role);
    format!(
        r#"<m:FindItem Traversal="Shallow">
      <m:ItemShape>
        <t:BaseShape>IdOnly</t:BaseShape>
        <t:AdditionalProperties>
          <t:FieldURI FieldURI="item:Subject"/>
          <t:FieldURI FieldURI="item:DateTimeReceived"/>
          <t:FieldURI FieldURI="item:HasAttachments"/>
          <t:FieldURI FieldURI="message:IsRead"/>
          <t:FieldURI FieldURI="message:From"/>
        </t:AdditionalProperties>
      </m:ItemShape>
      <m:IndexedPageItemView MaxEntriesReturned="{limit}" Offset="0" BasePoint="Beginning"/>
      <m:SortOrder><t:FieldOrder Order="Descending"><t:FieldURI FieldURI="item:DateTimeReceived"/></t:FieldOrder></m:SortOrder>
      <m:ParentFolderIds><t:DistinguishedFolderId Id="{folder}"/></m:ParentFolderIds>
    </m:FindItem>"#
    )
}

pub fn get_items_body(ids: &[String]) -> String {
    let item_ids = ids
        .iter()
        .map(|id| format!(r#"<t:ItemId Id="{}"/>"#, xml_escape(id)))
        .collect::<Vec<_>>()
        .join("");
    format!(
        r#"<m:GetItem>
      <m:ItemShape>
        <t:BaseShape>IdOnly</t:BaseShape>
        <t:BodyType>Text</t:BodyType>
        <t:AdditionalProperties>
          <t:FieldURI FieldURI="item:Subject"/>
          <t:FieldURI FieldURI="item:DateTimeReceived"/>
          <t:FieldURI FieldURI="item:Body"/>
          <t:FieldURI FieldURI="item:HasAttachments"/>
          <t:FieldURI FieldURI="message:From"/>
        </t:AdditionalProperties>
      </m:ItemShape>
      <m:IncludeMimeContent>true</m:IncludeMimeContent>
      <m:ItemIds>{item_ids}</m:ItemIds>
    </m:GetItem>"#
    )
}

/// List the newest items in a folder (headers + received time, no body).
pub async fn find_items(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    role: &str,
    limit: u32,
) -> Result<Vec<EwsItem>, String> {
    let xml = call(http, acc, cred, &find_items_body(role, limit)).await?;
    Ok(parse_find_items(&xml))
}

/// Fetch full text bodies for a batch of item ids.
pub async fn get_items(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    ids: &[String],
) -> Result<Vec<EwsItem>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let xml = call(http, acc, cred, &get_items_body(ids)).await?;
    Ok(parse_get_items(&xml))
}

pub async fn test(http: &reqwest::Client, acc: &Account, cred: &Credential) -> Result<(), String> {
    let items = find_items(http, acc, cred, "inbox", 1).await?;
    let _ = items;
    Ok(())
}

/// Send via CreateItem with `SendAndSaveCopy`.
pub async fn send(http: &reqwest::Client, acc: &Account, cred: &Credential, outgoing: &Outgoing) -> Result<(), String> {
    let to = outgoing
        .to
        .iter()
        .map(|a| recipient_xml("ToRecipients", a))
        .collect::<Vec<_>>()
        .join("");
    let cc = outgoing
        .cc
        .iter()
        .map(|a| recipient_xml("CcRecipients", a))
        .collect::<Vec<_>>()
        .join("");

    let body = format!(
        r#"<m:CreateItem MessageDisposition="SendAndSaveCopy">
      <m:Items>
        <t:Message>
          <t:Subject>{}</t:Subject>
          <t:Body BodyType="Text">{}</t:Body>
          {to}{cc}
        </t:Message>
      </m:Items>
    </m:CreateItem>"#,
        xml_escape(&outgoing.subject),
        xml_escape(&outgoing.text)
    );
    call(http, acc, cred, &body).await?;
    Ok(())
}

fn recipient_xml(tag: &str, addr: &Address) -> String {
    format!(
        r#"<t:{tag}><t:Mailbox><t:Name>{}</t:Name><t:EmailAddress>{}</t:EmailAddress></t:Mailbox></t:{tag}>"#,
        xml_escape(&addr.name),
        xml_escape(&addr.email)
    )
}

/* ------------------------------------------------------------------ parsing */

fn local_name(e: &quick_xml::events::BytesStart<'_>) -> String {
    String::from_utf8_lossy(e.name().local_name().as_ref()).to_string()
}

fn local_name_end(e: &quick_xml::events::BytesEnd<'_>) -> String {
    String::from_utf8_lossy(e.name().local_name().as_ref()).to_string()
}

fn attr(e: &quick_xml::events::BytesStart<'_>, want: &str) -> Option<String> {
    for a in e.attributes().flatten() {
        if String::from_utf8_lossy(a.key.local_name().as_ref()) == want {
            return a.unescape_value().ok().map(|v| v.to_string());
        }
    }
    None
}

fn parse_find_items(xml: &str) -> Vec<EwsItem> {
    let mut reader = Reader::from_str(xml);
    reader.trim_text(true);
    let mut buf: Vec<u8> = Vec::new();
    let mut items: Vec<EwsItem> = Vec::new();
    let mut current: Option<EwsItem> = None;
    let mut field: Option<String> = None;
    // quick_xml can deliver a large MimeContent base64 blob as several Text
    // events; the old code took only the last slice, losing everything before
    // it and decoding garbage. Accumulate here, decode on the closing tag.
    let mut mime_buf = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = local_name(&e);
                if name == "Message" {
                    current = Some(EwsItem::default());
                } else if name == "ItemId" {
                    if let Some(item) = current.as_mut() {
                        if let Some(id) = attr(&e, "Id") {
                            item.item_id = id;
                        }
                    }
                } else if current.is_some() {
                    field = Some(name);
                }
            }
            Ok(Event::Empty(e)) => {
                if local_name(&e) == "ItemId" {
                    if let Some(item) = current.as_mut() {
                        if let Some(id) = attr(&e, "Id") {
                            item.item_id = id;
                        }
                    }
                }
            }
            Ok(Event::Text(t)) => {
                if let (Some(item), Some(f)) = (current.as_mut(), field.as_deref()) {
                    let text = t.unescape().unwrap_or_default().to_string();
                    match f {
                        "Subject" => item.subject = text,
                        "DateTimeReceived" => item.date = normalize_datetime(&text),
                        "Name" => item.from_name = text,
                        "EmailAddress" => item.from_email = text,
                        "IsRead" => item.is_read = text.eq_ignore_ascii_case("true"),
                        "MimeContent" => mime_buf.push_str(&text),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                let name = local_name_end(&e);
                // A MimeContent closing tag: decode the accumulated blob once.
                if field.as_deref() == Some("MimeContent") && mime_buf.len() > 64 {
                    if let Some(item) = current.as_mut() {
                        item.mime = crate::util::unb64(&mime_buf).ok();
                    }
                    mime_buf.clear();
                }
                if name == "Message" {
                    if let Some(item) = current.take() {
                        items.push(item);
                    }
                }
                field = None;
            }
            Ok(Event::Eof) => break,
            // On a parse error, keep what we have so far rather than throwing
            // away every item after the bad byte.
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    items.retain(|i| !i.item_id.is_empty());
    items
}

fn parse_get_items(xml: &str) -> Vec<EwsItem> {
    let mut reader = Reader::from_str(xml);
    reader.trim_text(false);
    let mut buf: Vec<u8> = Vec::new();
    let mut items: Vec<EwsItem> = Vec::new();
    let mut current: Option<EwsItem> = None;
    let mut field: Option<String> = None;
    // GetItem responses carry MimeContent (we ask for it with
    // IncludeMimeContent). The old parser had no "MimeContent" arm, so the
    // base64 blob fell into `_ => {}` and every EWS message ended up with an
    // empty body. Accumulate the text events and decode on close.
    let mut mime_buf = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = local_name(&e);
                if name == "Message" {
                    current = Some(EwsItem::default());
                } else if name == "ItemId" {
                    if let Some(item) = current.as_mut() {
                        if let Some(id) = attr(&e, "Id") {
                            item.item_id = id;
                        }
                    }
                } else if current.is_some() {
                    field = Some(name);
                }
            }
            Ok(Event::Empty(e)) => {
                if local_name(&e) == "ItemId" {
                    if let Some(item) = current.as_mut() {
                        if let Some(id) = attr(&e, "Id") {
                            item.item_id = id;
                        }
                    }
                }
            }
            Ok(Event::Text(t)) => {
                if let (Some(item), Some(f)) = (current.as_mut(), field.as_deref()) {
                    let text = t.unescape().unwrap_or_default().to_string();
                    match f {
                        "Subject" => item.subject = text,
                        "DateTimeReceived" => item.date = normalize_datetime(&text),
                        "Body" => item.body.push_str(&text),
                        "Name" => item.from_name = text,
                        "EmailAddress" => item.from_email = text,
                        "IsRead" => item.is_read = text.eq_ignore_ascii_case("true"),
                        "MimeContent" => mime_buf.push_str(&text),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                let name = local_name_end(&e);
                if field.as_deref() == Some("MimeContent") && mime_buf.len() > 64 {
                    if let Some(item) = current.as_mut() {
                        item.mime = crate::util::unb64(&mime_buf).ok();
                    }
                    mime_buf.clear();
                }
                if name == "Message" {
                    if let Some(item) = current.take() {
                        items.push(item);
                    }
                }
                field = None;
            }
            Ok(Event::Eof) => break,
            Err(_) => break,
            _ => {}
        }
        buf.clear();
    }

    items.retain(|i| !i.item_id.is_empty());
    items
}

fn normalize_datetime(raw: &str) -> String {
    chrono::DateTime::parse_from_rfc3339(raw)
        .map(|d| d.with_timezone(&chrono::Utc).to_rfc3339_opts(chrono::SecondsFormat::Secs, true))
        .unwrap_or_else(|_| now_iso())
}

fn first_tag_text(xml: &str, tag: &str) -> Option<String> {
    // Match the specific closing tag `</{tag}` rather than the first `</` in
    // the body: an EWS error response can carry a MessageText whose text
    // contains `</` (e.g. an echoed XML fragment), which would truncate the
    // message prematurely.
    let open = format!("<{tag}");
    let start = xml.find(&open)?;
    let after = xml[start..].find('>')? + start + 1;
    let close = format!("</{tag}");
    let end = xml[after..].find(&close)? + after;
    let text = xml[after..end].trim();
    if text.is_empty() {
        None
    } else {
        Some(text.to_string())
    }
}

pub fn xml_escape(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

/// Convert an EWS item into the same shape the MIME parser produces. When the
/// server handed us the full MIME content we simply reuse the regular parser —
/// that is what makes attachments, HTML bodies and threading headers work for
/// Exchange accounts without a second code path.
pub fn to_parsed(item: &EwsItem) -> Parsed {
    if let Some(bytes) = &item.mime {
        if bytes.len() > 64 {
            let mut parsed = crate::mail::mime::parse(bytes);
            if parsed.message_id.is_empty() {
                parsed.message_id = item.item_id.clone();
            }
            return parsed;
        }
    }

    Parsed {
        message_id: item.item_id.clone(),
        in_reply_to: None,
        references: vec![],
        from: Address {
            name: item.from_name.clone(),
            email: item.from_email.clone(),
        },
        to: vec![],
        cc: vec![],
        reply_to: None,
        subject: if item.subject.is_empty() { "(无主题)".into() } else { item.subject.clone() },
        date: item.date.clone(),
        text: if item.body.trim().is_empty() { "(无正文)".into() } else { item.body.clone() },
        html: None,
        attachments: if item.has_attachments {
            vec![Attachment { filename: "附件".into(), mime: "application/octet-stream".into(), size: 0, content_id: None }]
        } else {
            vec![]
        },
        size: item.body.len() as u64,
        raw: None,
    }
}

#[allow(dead_code)]
pub fn capabilities_note() -> serde_json::Value {
    json!({
        "ews": true,
        "mapi": false,
        "note": "MAPI/HTTP 未实现：它是二进制 RPC 协议，EWS 是 Exchange 的官方 SOAP 替代。"
    })
}

pub fn flags_for(item: &EwsItem) -> Flags {
    Flags { seen: item.is_read, ..Default::default() }
}
