//! Exchange Web Services (SOAP) transport.
//!
//! Covers what a mail client actually needs from EWS: list a folder, read item
//! bodies, flip `IsRead`/`FlagStatus` back to the server, send through
//! `CreateItem`, and hold a `StreamingSubscription` so new mail does not have
//! to wait for the poller. Auth is Basic (on-prem Exchange) or Bearer (O365
//! with the EWS scope).
//!
//! Two EWS behaviours shape the code below:
//!
//! * `UpdateItem` is a compare-and-swap on `ChangeKey`. Every successful write
//!   returns a new key, and the next write with the old one fails with
//!   `ErrorIrresolvableConflict`. So the key is parsed out of *every* response
//!   and persisted by the caller — see [`UpdateResult::change_key`].
//! * A streaming connection is pinned to one back-end by the load balancer, so
//!   the `Set-Cookie` handed out by `Subscribe` must be replayed verbatim on
//!   `GetStreamingEvents`; otherwise the cluster routes the follow-up to a node
//!   that has never heard of the subscription. [`Subscription::cookies`] carries
//!   them, and no `cookie_store` feature is needed.

use quick_xml::events::Event;
use quick_xml::Reader;

use crate::mail::imap::Credential;
use crate::mail::mime::{Outgoing, Parsed};
use crate::model::{Account, Address, Attachment, Flags};
use crate::util::now_iso;

const NS_SOAP: &str = "http://schemas.xmlsoap.org/soap/envelope/";
const NS_T: &str = "http://schemas.microsoft.com/exchange/services/2006/types";
const NS_M: &str = "http://schemas.microsoft.com/exchange/services/2006/messages";
/// Bound each complete SOAP response before parsing it. This leaves room for
/// typical EWS batches while preventing an untrusted server from allocating an
/// unbounded response body in the client.
pub(super) const MAX_EWS_RESPONSE_BYTES: usize = 64 * 1024 * 1024;

/// One item as EWS describes it.
#[derive(Debug, Default, Clone)]
pub struct EwsItem {
    pub item_id: String,
    /// Needed by `UpdateItem` for its optimistic-concurrency check; ignoring it
    /// is what produces `ErrorIrresolvableConflict` on the *second* write to a
    /// message (star, then read).
    pub change_key: String,
    pub subject: String,
    pub from_name: String,
    pub from_email: String,
    pub to: Vec<Address>,
    pub cc: Vec<Address>,
    pub bcc: Vec<Address>,
    pub date: String,
    pub body: String,
    /// EWS can return either plain text or markup in item:Body.
    pub body_is_html: bool,
    pub has_attachments: bool,
    pub is_read: bool,
    /// Raw `item:Flag/FlagStatus` — `Flagged`, `NotFlagged` or `Complete`.
    /// `None` when the server omitted the element (an unflagged item).
    pub flag_status: Option<String>,
    /// Full RFC 822 bytes when the server returned `MimeContent`.
    pub mime: Option<Vec<u8>>,
}

impl EwsItem {
    pub fn flagged(&self) -> bool {
        is_flagged(self.flag_status.as_deref())
    }
}

/// EWS reports a star as a tri-state. Only `Flagged` means "starred": `Complete`
/// is a finished follow-up flag, and `NotFlagged`/missing is no flag at all.
fn is_flagged(status: Option<&str>) -> bool {
    status.is_some_and(|s| s.trim().eq_ignore_ascii_case("Flagged"))
}

fn endpoint(acc: &Account) -> Result<String, String> {
    let url = acc.ews.url.trim();
    if url.is_empty() {
        return Err(
            "该账号没有配置 EWS 地址（形如 https://mail.corp.com/EWS/Exchange.asmx）".into(),
        );
    }
    let parsed = url::Url::parse(url).map_err(|_| "EWS 地址不是有效的 HTTPS URL".to_string())?;
    let test_loopback_http = cfg!(test)
        && parsed.scheme() == "http"
        && parsed.host_str().is_some_and(|host| {
            host == "localhost"
                || host
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|address| address.is_loopback())
        });
    if parsed.scheme() != "https" && !test_loopback_http {
        return Err("EWS 地址必须使用 HTTPS，以免邮箱凭据通过明文网络发送".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("EWS 地址中不能嵌入用户名或密码".into());
    }
    Ok(parsed.to_string())
}

fn envelope(body: &str) -> String {
    format!(
        r#"<?xml version="1.0" encoding="utf-8"?>
<soap:Envelope xmlns:soap="{NS_SOAP}" xmlns:t="{NS_T}" xmlns:m="{NS_M}">
  <soap:Header><t:RequestServerVersion Version="Exchange2013_SP1"/></soap:Header>
  <soap:Body>{body}</soap:Body>
</soap:Envelope>"#
    )
}

/// Attach the credential. Kept in one place so every call — including the
/// long-lived streaming one — authenticates identically.
fn authed(
    req: reqwest::RequestBuilder,
    acc: &Account,
    cred: &Credential,
) -> reqwest::RequestBuilder {
    let req = req
        .header("Content-Type", "text/xml; charset=utf-8")
        .header("Accept", "text/xml");
    match cred {
        Credential::Password(p) => req.basic_auth(
            if acc.username.is_empty() {
                &acc.email
            } else {
                &acc.username
            },
            Some(p),
        ),
        Credential::OAuth(t) => req.bearer_auth(t),
    }
}

/// One SOAP round trip, without interpreting the response.
///
/// Streaming needs the headers (`Set-Cookie`) and the raw body, so this returns
/// the response untouched and [`call`] layers the error handling on top.
async fn post(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    body: &str,
) -> Result<reqwest::Response, String> {
    let url = endpoint(acc)?;
    let req = authed(http.post(&url), acc, cred).body(envelope(body));
    req.send()
        .await
        .map_err(|e| format!("EWS 请求失败: {}", e.without_url()))
}

fn authentication_challenges(res: &reqwest::Response) -> Vec<&'static str> {
    const SCHEMES: [&str; 4] = ["Basic", "Bearer", "NTLM", "Negotiate"];
    let mut offered = Vec::new();
    for value in res.headers().get_all(reqwest::header::WWW_AUTHENTICATE) {
        let Ok(value) = value.to_str() else { continue };
        // A challenge starts with a scheme; parameters such as realm=... and
        // tokens are never included in the error shown to the user.
        for entry in value.split(',') {
            let Some(word) = entry.split_ascii_whitespace().next() else {
                continue;
            };
            if let Some(scheme) = SCHEMES
                .iter()
                .copied()
                .find(|s| s.eq_ignore_ascii_case(word))
            {
                if !offered.contains(&scheme) {
                    offered.push(scheme);
                }
            }
        }
    }
    offered
}

fn auth_scheme(cred: &Credential) -> &'static str {
    match cred {
        Credential::Password(_) => "Basic",
        Credential::OAuth(_) => "Bearer",
    }
}

fn redirected_to_another_origin(acc: &Account, res: &reqwest::Response) -> bool {
    reqwest::Url::parse(acc.ews.url.trim()).is_ok_and(|url| url.origin() != res.url().origin())
}

fn auth_error(acc: &Account, cred: &Credential, res: &reqwest::Response) -> String {
    if redirected_to_another_origin(acc, res) {
        return format!(
            "HTTP 401：EWS 跳转到了 {}。请向邮箱服务商确认最终的 EWS 地址并手动填写。",
            res.url().origin().ascii_serialization()
        );
    }
    let offered = authentication_challenges(res);
    let scheme = auth_scheme(cred);
    if !offered.is_empty() && !offered.contains(&scheme) {
        return format!(
            "HTTP 401：服务器要求 {} 认证，当前账号使用 {scheme}。",
            offered.join(" / ")
        );
    }
    match cred {
        Credential::Password(_) => {
            "HTTP 401：EWS 服务器拒绝登录。请核对 EWS 地址、登录用户名和 EWS 专用密码，并确认服务端允许 Basic 认证。".into()
        }
        Credential::OAuth(_) => {
            "HTTP 401：EWS 服务器拒绝令牌。请重新授权并确认账号具备 EWS 权限。".into()
        }
    }
}

async fn call(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    body: &str,
) -> Result<String, String> {
    let res = post(http, acc, cred, body).await?;
    read_soap_response(acc, cred, res).await
}

async fn read_soap_response(
    acc: &Account,
    cred: &Credential,
    res: reqwest::Response,
) -> Result<String, String> {
    let status = res.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(auth_error(acc, cred, &res));
    }
    let text = read_limited_text(res, MAX_EWS_RESPONSE_BYTES).await?;
    if !status.is_success() {
        let detail = fault_message(&text).unwrap_or_else(|| text.chars().take(300).collect());
        return Err(format!("EWS 返回 {status}: {}", with_code(&text, detail)));
    }
    if let Some(detail) = fault_message(&text) {
        return Err(format!("EWS 错误: {}", with_code(&text, detail)));
    }
    Ok(text)
}

pub(super) async fn read_limited_text(
    mut response: reqwest::Response,
    max_bytes: usize,
) -> Result<String, String> {
    if response
        .content_length()
        .is_some_and(|length| length > max_bytes as u64)
    {
        return Err(format!(
            "EWS 响应超过 {} MiB 限制，已停止读取",
            max_bytes / (1024 * 1024)
        ));
    }
    let mut body = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("读取 EWS 响应失败: {}", e.without_url()))?
    {
        if chunk.len() > max_bytes.saturating_sub(body.len()) {
            return Err(format!(
                "EWS 响应超过 {} MiB 限制，已停止读取",
                max_bytes / (1024 * 1024)
            ));
        }
        body.extend_from_slice(&chunk);
    }
    String::from_utf8(body).map_err(|_| "EWS 响应不是有效的 UTF-8 XML".into())
}

/// `ErrorInvalidPropertySet: The property …` — the code is what callers match
/// on (the message text is localised by some servers), so both are kept.
fn with_code(xml: &str, message: String) -> String {
    match first_tag_text(xml, "ResponseCode") {
        Some(code) if !code.eq_ignore_ascii_case("NoError") => format!("{code}: {message}"),
        _ => message,
    }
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

pub(super) fn find_items_page_body(role: &str, limit: u32, offset: u32) -> String {
    let folder = distinguished_folder(role);
    format!(
        r#"<m:FindItem Traversal="Shallow">
      <m:ItemShape>
        <t:BaseShape>IdOnly</t:BaseShape>
        <t:AdditionalProperties>
          <t:FieldURI FieldURI="item:Subject"/>
          <t:FieldURI FieldURI="item:DateTimeReceived"/>
          <t:FieldURI FieldURI="item:HasAttachments"/>
          <t:FieldURI FieldURI="item:Flag"/>
          <t:FieldURI FieldURI="message:IsRead"/>
          <t:FieldURI FieldURI="message:From"/>
        </t:AdditionalProperties>
      </m:ItemShape>
      <m:IndexedPageItemView MaxEntriesReturned="{limit}" Offset="{offset}" BasePoint="Beginning"/>
      <m:SortOrder><t:FieldOrder Order="Descending"><t:FieldURI FieldURI="item:DateTimeReceived"/></t:FieldOrder></m:SortOrder>
      <m:ParentFolderIds><t:DistinguishedFolderId Id="{folder}"/></m:ParentFolderIds>
    </m:FindItem>"#
    )
}

fn get_items_body_with_mime(ids: &[String], include_mime: bool) -> String {
    let item_ids = ids
        .iter()
        .map(|id| format!(r#"<t:ItemId Id="{}"/>"#, xml_escape(id)))
        .collect::<Vec<_>>()
        .join("");
    let include_mime = if include_mime {
        "<t:IncludeMimeContent>true</t:IncludeMimeContent>"
    } else {
        ""
    };
    format!(
        r#"<m:GetItem>
      <m:ItemShape>
        <t:BaseShape>IdOnly</t:BaseShape>
        {include_mime}
        <t:BodyType>HTML</t:BodyType>
        <t:AdditionalProperties>
          <t:FieldURI FieldURI="item:Subject"/>
          <t:FieldURI FieldURI="item:DateTimeReceived"/>
          <t:FieldURI FieldURI="item:Body"/>
          <t:FieldURI FieldURI="item:HasAttachments"/>
          <t:FieldURI FieldURI="item:Flag"/>
          <t:FieldURI FieldURI="message:IsRead"/>
          <t:FieldURI FieldURI="message:From"/>
        </t:AdditionalProperties>
      </m:ItemShape>
      <m:ItemIds>{item_ids}</m:ItemIds>
    </m:GetItem>"#
    )
}

pub fn get_items_body(ids: &[String]) -> String {
    get_items_body_with_mime(ids, true)
}

/// List the newest items in a folder (headers + received time, no body).
pub async fn find_items(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    role: &str,
    limit: u32,
) -> Result<Vec<EwsItem>, String> {
    Ok(find_items_page(http, acc, cred, role, limit, 0)
        .await?
        .items)
}

pub(super) struct ItemPage {
    pub items: Vec<EwsItem>,
    pub total: u32,
    pub next_offset: Option<u32>,
}

pub(super) async fn find_items_page(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    role: &str,
    limit: u32,
    offset: u32,
) -> Result<ItemPage, String> {
    let body = find_items_page_body(role, limit, offset);
    let mut response = post(http, acc, cred, &body).await?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED
        && !redirected_to_another_origin(acc, &response)
    {
        let offered = authentication_challenges(&response);
        // A compatible server can reject one read intermittently. Retry the
        // read once, without replaying writes or trying another credential.
        if offered.is_empty() || offered.contains(&auth_scheme(cred)) {
            drop(response);
            tokio::time::sleep(std::time::Duration::from_millis(250)).await;
            response = post(http, acc, cred, &body).await?;
        }
    }
    let xml = read_soap_response(acc, cred, response).await?;
    if first_tag_text(&xml, "ResponseCode").as_deref() != Some("NoError") {
        return Err(
            "服务器没有返回有效的 EWS 邮件列表，请检查 EWS 地址是否指向 Exchange.asmx。".into(),
        );
    }
    parse_item_page(&xml, offset, limit)
}

fn parse_item_page(xml: &str, offset: u32, limit: u32) -> Result<ItemPage, String> {
    let items = parse_find_items(xml);
    let mut reader = Reader::from_str(xml);
    loop {
        match reader.read_event() {
            Ok(Event::Start(e) | Event::Empty(e)) if local_name(&e) == "RootFolder" => {
                let total = attr(&e, "TotalItemsInView")
                    .and_then(|n| n.parse::<u32>().ok())
                    .unwrap_or_else(|| offset.saturating_add(items.len() as u32));
                let next_offset = match attr(&e, "IncludesLastItemInRange").as_deref() {
                    Some("false" | "0") => Some(
                        attr(&e, "IndexedPagingOffset")
                            .and_then(|n| n.parse::<u32>().ok())
                            .filter(|&n| n > offset)
                            .ok_or("EWS 返回了无效的下一页索引")?,
                    ),
                    Some("true" | "1") => None,
                    _ => {
                        let next = offset.saturating_add(items.len() as u32);
                        (next < total || items.len() >= limit as usize).then_some(next)
                    }
                };
                return Ok(ItemPage {
                    items,
                    total,
                    next_offset,
                });
            }
            Ok(Event::Eof) | Err(_) => return Err("EWS 响应缺少有效的邮件列表".into()),
            _ => {}
        }
    }
}

/// Fetch full bodies for a batch of item ids.
pub async fn get_items(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    ids: &[String],
) -> Result<Vec<EwsItem>, String> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let xml = match call(http, acc, cred, &get_items_body(ids)).await {
        Ok(xml) => xml,
        Err(err) if mime_content_unsupported(&err) => {
            crate::trace::log(&format!(
                "ews | GetItem 的 MimeContent 不受服务器支持，改用结构化正文: {err}"
            ));
            call(http, acc, cred, &get_items_body_with_mime(ids, false)).await?
        }
        Err(err) => return Err(err),
    };
    Ok(parse_get_items(&xml))
}

/// Re-read one item's identity (id + fresh `ChangeKey`) without pulling a body.
///
/// Used when a write failed with `ErrorIrresolvableConflict`: the key rotated
/// underneath us (Outlook moved the item, a rule touched it), so the retry has
/// to start from the server's current key.
pub async fn get_item_ref(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    id: &str,
) -> Result<(String, String), String> {
    // This lookup only needs ItemId/ChangeKey; avoiding MimeContent keeps it
    // compatible with EWS servers that do not expose the MIME property.
    let xml = call(
        http,
        acc,
        cred,
        &get_items_body_with_mime(&[id.to_string()], false),
    )
    .await?;
    parse_get_items(&xml)
        .into_iter()
        .next()
        .map(|item| (item.item_id, item.change_key))
        .filter(|(id, _)| !id.is_empty())
        .ok_or_else(|| "EWS 没有返回该邮件的 ItemId".to_string())
}

pub async fn test(http: &reqwest::Client, acc: &Account, cred: &Credential) -> Result<(), String> {
    find_items(http, acc, cred, "inbox", 1).await.map(|_| ())
}

/* --------------------------------------------------------------------- send */

/// The copy Exchange filed into Sent Items, so the local row can keep writing
/// back (star/read) to the real item instead of a fabricated id.
#[derive(Debug, Default, Clone)]
pub struct SentRef {
    pub item_id: String,
    pub change_key: String,
}

/// Send one message through `CreateItem`, using the same RFC 822 bytes the SMTP
/// path would put on the wire.
///
/// `MimeContent` is the faithful path: the existing renderer already sets the
/// correct `Date`, `Message-ID`, `In-Reply-To`, `References`, multipart
/// alternative bodies and base64 attachments, so Exchange files exactly the
/// message the user composed. A server that rejects the property (a few
/// on-prem builds with a restricted schema) gets a structured fallback built
/// from the same `Outgoing` value.
pub async fn send(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    outgoing: &Outgoing,
) -> Result<SentRef, String> {
    let raw = crate::mail::mime::render_for_ews(outgoing);
    match call(http, acc, cred, &create_item_mime_body(&raw)).await {
        Ok(xml) => parse_sent_ref(&xml),
        Err(err) if mime_content_unsupported(&err) => {
            crate::trace::log(&format!(
                "ews | MimeContent 被拒，改用结构化 CreateItem: {err}"
            ));
            let xml = call(http, acc, cred, &create_item_structured_body(outgoing)).await?;
            parse_sent_ref(&xml)
        }
        Err(err) => Err(err),
    }
}

/// Save a draft in Exchange. Create the replacement first; callers may then
/// remove the previous item using its stored ItemId/ChangeKey.
pub async fn save_draft(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    outgoing: &Outgoing,
) -> Result<SentRef, String> {
    let raw = crate::mail::mime::render_for_ews(outgoing);
    let body = create_draft_mime_body(&raw);
    let xml = match call(http, acc, cred, &body).await {
        Ok(xml) => xml,
        Err(err) if mime_content_unsupported(&err) => {
            let structured = create_item_structured_body(outgoing)
                .replace(
                    "MessageDisposition=\"SendAndSaveCopy\"",
                    "MessageDisposition=\"SaveOnly\"",
                )
                .replace("Id=\"sentitems\"", "Id=\"drafts\"");
            call(http, acc, cred, &structured).await?
        }
        Err(err) => return Err(err),
    };
    parse_sent_ref(&xml).map_err(|err| format!("EWS 保存草稿失败: {err}"))
}

pub fn create_draft_mime_body(raw: &[u8]) -> String {
    format!(
        r#"<m:CreateItem MessageDisposition="SaveOnly">
          <m:SavedItemFolderId><t:DistinguishedFolderId Id="drafts"/></m:SavedItemFolderId>
          <m:Items><t:Message><t:MimeContent CharacterSet="UTF-8">{}</t:MimeContent></t:Message></m:Items>
        </m:CreateItem>"#,
        crate::util::b64(raw)
    )
}

pub async fn delete_draft(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    item_id: &str,
    change_key: &str,
) -> Result<(), String> {
    let xml = call(
        http,
        acc,
        cred,
        &delete_item_body(item_id, change_key, true),
    )
    .await?;
    single_result(&xml, "删除草稿")
}

/// `SendAndSaveCopy` + an explicit `SavedItemFolderId` is what makes Exchange
/// file its own copy: no `Append` round trip, and the Sent Items copy is
/// identical to what the recipients received.
pub fn create_item_mime_body(raw: &[u8]) -> String {
    format!(
        r#"<m:CreateItem MessageDisposition="SendAndSaveCopy">
      <m:SavedItemFolderId><t:DistinguishedFolderId Id="sentitems"/></m:SavedItemFolderId>
      <m:Items>
        <t:Message>
          <t:MimeContent CharacterSet="UTF-8">{}</t:MimeContent>
        </t:Message>
      </m:Items>
    </m:CreateItem>"#,
        crate::util::b64(raw)
    )
}

/// Fallback shape: every property spelled out, including attachments.
///
/// Threading headers cannot be set through `InternetMessageHeaders` on create,
/// so a reply sent through this path does not link back to its parent — which
/// is why it is only used when `MimeContent` is refused.
pub fn create_item_structured_body(outgoing: &Outgoing) -> String {
    let recipients = |tag: &str, list: &[Address]| -> String {
        if list.is_empty() {
            return String::new();
        }
        list.iter()
            .map(|a| recipient_xml(tag, a))
            .collect::<Vec<_>>()
            .join("")
    };
    let body_type = if outgoing.html.is_some() {
        "HTML"
    } else {
        "Text"
    };
    let body_text = outgoing
        .html
        .clone()
        .unwrap_or_else(|| outgoing.text.clone());
    let attachments = if outgoing.attachments.is_empty() {
        String::new()
    } else {
        let files = outgoing
            .attachments
            .iter()
            .map(|a| {
                format!(
                    r#"<t:FileAttachment><t:Name>{}</t:Name><t:ContentType>{}</t:ContentType><t:Content>{}</t:Content></t:FileAttachment>"#,
                    xml_escape(&a.filename),
                    xml_escape(&a.mime),
                    crate::util::b64(&a.data)
                )
            })
            .collect::<Vec<_>>()
            .join("");
        format!("<t:Attachments>{files}</t:Attachments>")
    };
    format!(
        r#"<m:CreateItem MessageDisposition="SendAndSaveCopy">
      <m:SavedItemFolderId><t:DistinguishedFolderId Id="sentitems"/></m:SavedItemFolderId>
      <m:Items>
        <t:Message>
          <t:Subject>{}</t:Subject>
          <t:Body BodyType="{body_type}">{}</t:Body>
          {}{}{}{}
        </t:Message>
      </m:Items>
    </m:CreateItem>"#,
        xml_escape(&outgoing.subject),
        xml_escape(&body_text),
        recipients("ToRecipients", &outgoing.to),
        recipients("CcRecipients", &outgoing.cc),
        recipients("BccRecipients", &outgoing.bcc),
        attachments
    )
}

/// Whether the failure means "this server will not take MimeContent", as
/// opposed to a real problem (auth, mailbox full, bad recipient) that a second
/// request would only repeat.
fn mime_content_unsupported(err: &str) -> bool {
    let lowered = err.to_ascii_lowercase();
    lowered.contains("mimecontent")
        || lowered.contains("errorinvalidpropertyset")
        || lowered.contains("errorinvalidpropertyrequest")
        || lowered.contains("errorschemavalidation")
}

fn recipient_xml(tag: &str, addr: &Address) -> String {
    format!(
        r#"<t:{tag}><t:Mailbox><t:Name>{}</t:Name><t:EmailAddress>{}</t:EmailAddress></t:Mailbox></t:{tag}>"#,
        xml_escape(&addr.name),
        xml_escape(&addr.email)
    )
}

/* ------------------------------------------------------------------- update */

/// One property write against one item.
///
/// `seen` and `flagged` are `Option` because the two flags are independent: a
/// single click on the star must not send an `IsRead` element at all (which
/// would resurrect a read state the user changed elsewhere).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FlagUpdate {
    pub item_id: String,
    pub change_key: String,
    pub seen: Option<bool>,
    pub flagged: Option<bool>,
}

/// Result for one [`FlagUpdate`], index-aligned with the request.
#[derive(Debug, Clone, Default)]
pub struct UpdateResult {
    pub item_id: String,
    /// New `ChangeKey` on success — the caller must persist it.
    pub change_key: String,
    /// Empty on success, otherwise the server's `MessageText`/code.
    pub error: String,
}

impl UpdateResult {
    pub fn ok(&self) -> bool {
        self.error.is_empty()
    }

    /// The retryable case: someone else changed the item, so our key is stale.
    pub fn conflict(&self) -> bool {
        let lowered = self.error.to_ascii_lowercase();
        lowered.contains("errorirresolvableconflict")
            || lowered.contains("errorinvalidchangekey")
            || lowered.contains("change key")
    }
}

pub fn update_items_body(updates: &[FlagUpdate]) -> String {
    let changes = updates
        .iter()
        .map(|u| {
            let mut fields = String::new();
            if let Some(seen) = u.seen {
                fields.push_str(&format!(
                    r#"<t:SetItemField><t:FieldURI FieldURI="message:IsRead"/><t:Message><t:IsRead>{seen}</t:IsRead></t:Message></t:SetItemField>"#
                ));
            }
            if let Some(flagged) = u.flagged {
                // `NotFlagged` rather than an empty `<t:Flag/>`: Exchange treats
                // a missing FlagStatus as "unchanged" on some builds.
                let status = if flagged { "Flagged" } else { "NotFlagged" };
                fields.push_str(&format!(
                    r#"<t:SetItemField><t:FieldURI FieldURI="item:Flag"/><t:Message><t:Flag><t:FlagStatus>{status}</t:FlagStatus></t:Flag></t:Message></t:SetItemField>"#
                ));
            }
            // An empty `ChangeKey=""` is not the same as omitting the attribute:
            // EWS reads a present-but-empty key as a mismatch. A row whose key we
            // never received sends the id alone, which `AlwaysOverwrite` accepts.
            let key_attr = if u.change_key.is_empty() {
                String::new()
            } else {
                format!(r#" ChangeKey="{}""#, xml_escape(&u.change_key))
            };
            format!(
                r#"<t:ItemChange><t:ItemId Id="{}"{key_attr}/><t:Updates>{fields}</t:Updates></t:ItemChange>"#,
                xml_escape(&u.item_id)
            )
        })
        .collect::<Vec<_>>()
        .join("");

    format!(
        r#"<m:UpdateItem MessageDisposition="SaveOnly" ConflictResolution="AlwaysOverwrite">
      <m:ItemChanges>{changes}</m:ItemChanges>
    </m:UpdateItem>"#
    )
}

/// Write `IsRead` / `FlagStatus` back for a batch of items.
///
/// Partial success is normal (one item was moved in Outlook a second ago), so
/// this returns one result per request instead of failing the whole batch: the
/// caller keeps the writes that landed and retries the ones that did not.
pub async fn update_items(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    updates: &[FlagUpdate],
) -> Result<Vec<UpdateResult>, String> {
    if updates.is_empty() {
        return Ok(Vec::new());
    }
    let xml = call(http, acc, cred, &update_items_body(updates)).await?;
    let parsed = parse_response_messages(&xml);
    Ok(updates
        .iter()
        .enumerate()
        .map(|(index, request)| {
            let response = parsed.get(index);
            UpdateResult {
                item_id: response
                    .and_then(|r| r.item_id.clone())
                    .unwrap_or_else(|| request.item_id.clone()),
                change_key: response
                    .and_then(|r| r.change_key.clone())
                    .unwrap_or_default(),
                error: response
                    .map(|r| r.error.clone())
                    .unwrap_or_else(|| "EWS 没有返回该条目的处理结果".to_string()),
            }
        })
        .collect())
}

/* ------------------------------------------------------ move & delete items */

/// `<t:ItemId Id="…" ChangeKey="…"/>`, omitting an empty key.
///
/// An empty `ChangeKey=""` is a *present* key to EWS and fails the comparison,
/// so a row that never received one sends the id alone.
fn item_id_xml(item_id: &str, change_key: &str) -> String {
    let key = if change_key.is_empty() {
        String::new()
    } else {
        format!(r#" ChangeKey="{}""#, xml_escape(change_key))
    };
    format!(r#"<t:ItemId Id="{}"{key}/>"#, xml_escape(item_id))
}

pub fn move_item_body(item_id: &str, change_key: &str, role: &str) -> String {
    let folder = distinguished_folder(role);
    format!(
        r#"<m:MoveItem>
      <m:ItemIds>{}</m:ItemIds>
      <m:ToFolderId><t:DistinguishedFolderId Id="{folder}"/></m:ToFolderId>
    </m:MoveItem>"#,
        item_id_xml(item_id, change_key)
    )
}

/// `MoveItem` addressed by a real `FolderId` instead of a distinguished role.
///
/// Only the six system folders have a distinguished id; a folder the user
/// created in Outlook is addressable by id alone, so 「移动到…」 on Exchange
/// needs [`resolve_folder_id`] first.
pub fn move_item_to_folder_body(item_id: &str, change_key: &str, folder_id: &str) -> String {
    format!(
        r#"<m:MoveItem>
      <m:ItemIds>{}</m:ItemIds>
      <m:ToFolderId><t:FolderId Id="{}"/></m:ToFolderId>
    </m:MoveItem>"#,
        item_id_xml(item_id, change_key),
        xml_escape(folder_id)
    )
}

/* ------------------------------------------------- folders by display name */

/// One folder as `FindFolder` describes it.
#[derive(Debug, Clone, Default)]
pub struct EwsFolder {
    pub id: String,
    pub name: String,
}

/// Find every folder called `name` anywhere under the mailbox root.
///
/// `Traversal="Deep"` plus an `IsEqualTo` restriction on `folder:DisplayName`:
/// the server does the filtering, so an account with hundreds of folders still
/// costs one small response.
pub fn find_folder_body(name: &str) -> String {
    format!(
        r#"<m:FindFolder Traversal="Deep">
      <m:FolderShape>
        <t:BaseShape>IdOnly</t:BaseShape>
        <t:AdditionalProperties><t:FieldURI FieldURI="folder:DisplayName"/></t:AdditionalProperties>
      </m:FolderShape>
      <m:IndexedPageFolderView MaxEntriesReturned="32" Offset="0" BasePoint="Beginning"/>
      <m:Restriction>
        <t:IsEqualTo>
          <t:FieldURI FieldURI="folder:DisplayName"/>
          <t:FieldURIOrConstant><t:Constant Value="{}"/></t:FieldURIOrConstant>
        </t:IsEqualTo>
      </m:Restriction>
      <m:ParentFolderIds><t:DistinguishedFolderId Id="msgfolderroot"/></m:ParentFolderIds>
    </m:FindFolder>"#,
        xml_escape(name)
    )
}

/// `<t:Folder>` elements of a `FindFolder` response, in document order.
pub fn parse_folders(xml: &str) -> Vec<EwsFolder> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut buf: Vec<u8> = Vec::new();
    let mut out: Vec<EwsFolder> = Vec::new();
    let mut current: Option<EwsFolder> = None;
    let mut in_name = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => match local_name(&e).as_str() {
                // `Folders` is the container; only `Folder` is an entry.
                "Folder" => current = Some(EwsFolder::default()),
                "FolderId" => {
                    if let (Some(folder), Some(id)) = (current.as_mut(), attr(&e, "Id")) {
                        folder.id = id;
                    }
                }
                "DisplayName" => in_name = true,
                _ => {}
            },
            // `<t:FolderId Id="…"/>` is self-closing, and quick-xml reports that
            // as `Empty` — never as Start+End, so it needs its own arm.
            Ok(Event::Empty(e)) if local_name(&e) == "FolderId" => {
                if let (Some(folder), Some(id)) = (current.as_mut(), attr(&e, "Id")) {
                    folder.id = id;
                }
            }
            Ok(event @ (Event::Text(_) | Event::GeneralRef(_))) if in_name => {
                if let Some(folder) = current.as_mut() {
                    folder.name = crate::util::xml_event_text(event)
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                }
            }
            Ok(Event::End(e)) => match local_name_end(&e).as_str() {
                "DisplayName" => in_name = false,
                "Folder" => {
                    if let Some(folder) = current.take().filter(|f| !f.id.is_empty()) {
                        out.push(folder);
                    }
                }
                _ => {}
            },
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
        buf.clear();
    }
    out
}

/// Turn a folder's display name into the id `MoveItem` has to address.
pub async fn resolve_folder_id(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    name: &str,
) -> Result<String, String> {
    let xml = call(http, acc, cred, &find_folder_body(name)).await?;
    let wanted = name.to_lowercase();
    parse_folders(&xml)
        .into_iter()
        // The restriction already filtered server-side; matching again keeps a
        // server that ignores it from moving mail into the wrong folder.
        .find(|f| f.name.to_lowercase() == wanted)
        .map(|f| f.id)
        .ok_or_else(|| format!("服务器上没有找到文件夹「{name}」"))
}

pub fn delete_item_body(item_id: &str, change_key: &str, permanent: bool) -> String {
    // `HardDelete` skips 已删除的项目 entirely — that is what 彻底删除 means.
    let kind = if permanent {
        "HardDelete"
    } else {
        "SoftDelete"
    };
    format!(
        r#"<m:DeleteItem DeleteType="{kind}">
      <m:ItemIds>{}</m:ItemIds>
    </m:DeleteItem>"#,
        item_id_xml(item_id, change_key)
    )
}

/// Did the response describe the item as already gone?
///
/// Moving or deleting something another client removed a second earlier is not
/// a failure: the caller's target state is reached either way, and surfacing it
/// would show the user "找不到该邮件" for an action that visibly worked.
fn already_gone(error: &str) -> bool {
    let lowered = error.to_ascii_lowercase();
    lowered.contains("erroritemnotfound")
        || lowered.contains("errorinvalididmalformed")
        || lowered.contains("errorfolderdeleted")
}

fn single_result(xml: &str, what: &str) -> Result<(), String> {
    match parse_response_messages(xml).into_iter().next() {
        Some(row) if row.success => Ok(()),
        Some(row) if already_gone(&row.error) => Ok(()),
        Some(row) if row.error.is_empty() => Err(format!("EWS {what}没有返回原因")),
        Some(row) => Err(row.error),
        None => Err(format!("EWS 没有返回{what}结果")),
    }
}

pub async fn move_item(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    item_id: &str,
    change_key: &str,
    role: &str,
) -> Result<(), String> {
    let xml = call(http, acc, cred, &move_item_body(item_id, change_key, role)).await?;
    single_result(&xml, "移动")
}

/// 移动到 a folder that has no distinguished id (a user-created one).
pub async fn move_item_to_folder(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    item_id: &str,
    change_key: &str,
    folder_id: &str,
) -> Result<(), String> {
    let body = move_item_to_folder_body(item_id, change_key, folder_id);
    let xml = call(http, acc, cred, &body).await?;
    single_result(&xml, "移动")
}

pub async fn delete_item(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    item_id: &str,
    change_key: &str,
    permanent: bool,
) -> Result<(), String> {
    let xml = call(
        http,
        acc,
        cred,
        &delete_item_body(item_id, change_key, permanent),
    )
    .await?;
    single_result(&xml, "删除")
}

/* -------------------------------------------------------------- streaming */

/// A live streaming subscription: the id, the watermark to resume from, and the
/// load-balancer cookies that pin follow-up requests to the same back end.
#[derive(Debug, Default, Clone)]
pub struct Subscription {
    pub id: String,
    pub watermark: String,
    pub cookies: Vec<String>,
}

pub fn subscribe_body() -> String {
    r#"<m:Subscribe>
      <m:StreamingSubscriptionRequest>
        <t:FolderIds><t:DistinguishedFolderId Id="inbox"/></t:FolderIds>
        <t:EventTypes>
          <t:EventType>NewMailEvent</t:EventType>
          <t:EventType>CreatedEvent</t:EventType>
          <t:EventType>ModifiedEvent</t:EventType>
          <t:EventType>DeletedEvent</t:EventType>
          <t:EventType>MovedEvent</t:EventType>
        </t:EventTypes>
      </m:StreamingSubscriptionRequest>
    </m:Subscribe>"#
        .to_string()
}

pub fn get_streaming_events_body(subscription_id: &str, timeout_minutes: u32) -> String {
    format!(
        r#"<m:GetStreamingEvents>
      <m:SubscriptionIds><t:SubscriptionId>{}</t:SubscriptionId></m:SubscriptionIds>
      <m:ConnectionTimeout>{timeout_minutes}</m:ConnectionTimeout>
    </m:GetStreamingEvents>"#,
        xml_escape(subscription_id)
    )
}

pub fn unsubscribe_body(subscription_id: &str) -> String {
    format!(
        r#"<m:Unsubscribe><m:SubscriptionId>{}</m:SubscriptionId></m:Unsubscribe>"#,
        xml_escape(subscription_id)
    )
}

/// Register a streaming subscription for the inbox.
///
/// `Set-Cookie` is captured here rather than through a cookie jar: the client
/// used for streaming is built specifically for it, and replaying the header
/// makes the affinity explicit (and testable) instead of implicit.
pub async fn subscribe(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
) -> Result<Subscription, String> {
    let res = post(http, acc, cred, &subscribe_body()).await?;
    let status = res.status();
    if status == reqwest::StatusCode::UNAUTHORIZED {
        return Err(auth_error(acc, cred, &res));
    }
    let cookies = res
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|value| value.to_str().ok())
        .filter_map(cookie_pair)
        .collect::<Vec<_>>();
    let text = read_limited_text(res, MAX_EWS_RESPONSE_BYTES).await?;
    if !status.is_success() {
        let detail = fault_message(&text).unwrap_or_else(|| text.chars().take(300).collect());
        return Err(format!("EWS 订阅失败: {detail}"));
    }
    if let Some(detail) = fault_message(&text) {
        return Err(format!("EWS 订阅失败: {detail}"));
    }
    let id = first_tag_text(&text, "SubscriptionId")
        .ok_or_else(|| "EWS 订阅响应里没有 SubscriptionId".to_string())?;
    let watermark = first_tag_text(&text, "Watermark").unwrap_or_default();
    Ok(Subscription {
        id,
        watermark,
        cookies,
    })
}

/// Fire the long-poll. The caller streams the body; this only issues it.
///
/// `timeout_minutes` is the server-side hold time; the HTTP client must allow
/// strictly more than that or the request dies just before the server answers.
pub async fn get_streaming_events(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    subscription_id: &str,
    timeout_minutes: u32,
    cookies: &[String],
) -> Result<reqwest::Response, String> {
    let url = endpoint(acc)?;
    let mut req = authed(http.post(&url), acc, cred).body(envelope(&get_streaming_events_body(
        subscription_id,
        timeout_minutes,
    )));
    if !cookies.is_empty() {
        req = req.header("Cookie", cookies.join("; "));
    }
    let response = req
        .send()
        .await
        .map_err(|e| format!("EWS 推送连接失败: {}", e.without_url()))?;
    if response.status() == reqwest::StatusCode::UNAUTHORIZED {
        return Err(auth_error(acc, cred, &response));
    }
    Ok(response)
}

/// Best-effort: a subscription left behind also expires server-side, but
/// releasing it immediately is what keeps a deleted account from holding a
/// server slot for half an hour.
pub async fn unsubscribe(
    http: &reqwest::Client,
    acc: &Account,
    cred: &Credential,
    subscription_id: &str,
) {
    let _ = call(http, acc, cred, &unsubscribe_body(subscription_id)).await;
}

/// What one `GetStreamingEvents` frame carried.
#[derive(Debug, Default, Clone)]
pub struct StreamBatch {
    /// Event element names seen in this frame, e.g. `NewMailEvent`.
    pub events: Vec<String>,
    pub watermark: String,
    pub more_events: bool,
    /// `OK`, `Closed`, or empty when the frame carried no status element.
    pub connection_status: String,
    /// The server no longer knows this subscription: resubscribe.
    pub subscription_gone: bool,
    /// The response was a SOAP fault (any kind), so the body may be truncated
    /// mid-frame.
    pub fault: bool,
}

impl StreamBatch {
    /// True when the frame is worth an incremental sync.
    pub fn has_events(&self) -> bool {
        !self.events.is_empty()
    }

    pub fn is_closed(&self) -> bool {
        self.connection_status.eq_ignore_ascii_case("Closed")
    }
}

/// Reassembles `</soap:Envelope>`-delimited frames out of an HTTP chunk stream.
///
/// Exchange answers a streaming request with several complete SOAP documents in
/// one response body, and a chunk boundary can fall anywhere — including inside
/// a tag. Buffering and cutting on the closing tag is the only reliable split;
/// parsing per chunk would fail on most real responses.
#[derive(Debug, Default)]
pub struct StreamSplitter {
    buffer: Vec<u8>,
    /// Give up on a response that never terminates (a broken proxy that keeps
    /// the socket open and sends garbage): the watcher reconnects instead of
    /// growing without bound.
    max_bytes: usize,
}

impl StreamSplitter {
    pub fn new() -> Self {
        Self {
            buffer: Vec::new(),
            max_bytes: 8 * 1024 * 1024,
        }
    }

    /// Append a chunk, return every complete envelope it finished.
    pub fn push(&mut self, chunk: &[u8]) -> Vec<String> {
        self.buffer.extend_from_slice(chunk);
        let mut frames = Vec::new();
        while let Some(end) = envelope_end(&self.buffer) {
            let frame: Vec<u8> = self.buffer.drain(..end).collect();
            if let Ok(text) = String::from_utf8(frame) {
                frames.push(text);
            }
        }
        if self.buffer.len() > self.max_bytes {
            self.buffer.clear();
        }
        frames
    }

    /// Bytes waiting for the rest of their envelope.
    pub fn pending(&self) -> usize {
        self.buffer.len()
    }
}

fn envelope_end(buffer: &[u8]) -> Option<usize> {
    const CLOSERS: [&[u8]; 3] = [b"</soap:Envelope>", b"</SOAP-ENV:Envelope>", b"</Envelope>"];
    CLOSERS
        .iter()
        .filter_map(|closer| {
            buffer
                .windows(closer.len())
                .position(|window| window.eq_ignore_ascii_case(closer))
                .map(|position| position + closer.len())
        })
        .min()
}

/// Interpret one streaming frame.
///
/// The event element names are read from the XML rather than matched as text so
/// a subject line containing "NewMailEvent" cannot trigger a sync.
pub fn parse_stream_batch(xml: &str) -> StreamBatch {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut buf: Vec<u8> = Vec::new();
    let mut batch = StreamBatch::default();
    let mut field: Option<String> = None;
    let mut text_buf = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = local_name(&e);
                if is_event_element(&name) {
                    batch.events.push(name.clone());
                }
                field = Some(name);
                text_buf.clear();
            }
            Ok(Event::Empty(e)) => {
                let name = local_name(&e);
                if is_event_element(&name) {
                    batch.events.push(name);
                }
            }
            Ok(event @ (Event::Text(_) | Event::GeneralRef(_))) => {
                if field.is_some() {
                    text_buf.push_str(&crate::util::xml_event_text(event).unwrap_or_default());
                }
            }
            Ok(Event::End(e)) => {
                let name = local_name_end(&e);
                let text = text_buf.trim().to_string();
                match name.as_str() {
                    "Watermark" if !text.is_empty() => batch.watermark = text,
                    "MoreEvents" => batch.more_events = text.eq_ignore_ascii_case("true"),
                    "ConnectionStatus" if !text.is_empty() => batch.connection_status = text,
                    "ResponseCode" => {
                        let lowered = text.to_ascii_lowercase();
                        if lowered.contains("errorsubscriptionnotfound")
                            || lowered.contains("errorinvalidsubscription")
                        {
                            batch.subscription_gone = true;
                        }
                        if lowered.contains("errortimeoutexpired") {
                            // The hold time elapsed with nothing to report:
                            // nothing is wrong, just reconnect.
                            batch.connection_status = "Closed".into();
                        }
                    }
                    "MessageText" => batch.fault = true,
                    _ => {}
                }
                field = None;
                text_buf.clear();
            }
            Ok(Event::Eof) => break,
            Err(_) => {
                // A malformed frame still carries usable event names above.
                batch.fault = true;
                break;
            }
            _ => {}
        }
        buf.clear();
    }

    // Deduplicate: one notification can repeat the same event kind, and the
    // caller only needs to know *that* something moved.
    batch.events.sort();
    batch.events.dedup();
    batch
}

fn is_event_element(name: &str) -> bool {
    matches!(
        name,
        "NewMailEvent"
            | "CreatedEvent"
            | "ModifiedEvent"
            | "DeletedEvent"
            | "MovedEvent"
            | "CopiedEvent"
    )
}

/// `exchangecookie=abc; path=/; HttpOnly` → `exchangecookie=abc`.
fn cookie_pair(header: &str) -> Option<String> {
    let pair = header.split(';').next()?.trim();
    if pair.is_empty() || !pair.contains('=') {
        return None;
    }
    Some(pair.to_string())
}

/* ------------------------------------------------------------------ parsing */

fn local_name(e: &quick_xml::events::BytesStart<'_>) -> String {
    String::from_utf8_lossy(e.local_name().as_ref()).to_string()
}

fn local_name_end(e: &quick_xml::events::BytesEnd<'_>) -> String {
    String::from_utf8_lossy(e.local_name().as_ref()).to_string()
}

fn attr(e: &quick_xml::events::BytesStart<'_>, want: &str) -> Option<String> {
    for a in e.attributes().flatten() {
        if String::from_utf8_lossy(a.key.local_name().as_ref()) == want {
            let value = std::str::from_utf8(a.value.as_ref()).ok()?;
            return quick_xml::escape::unescape(value)
                .ok()
                .map(|v| v.to_string());
        }
    }
    None
}

/// `ItemId` carries both halves of an item's identity; every parser needs them.
fn read_item_id(e: &quick_xml::events::BytesStart<'_>, item: &mut EwsItem) {
    if let Some(id) = attr(e, "Id") {
        item.item_id = id;
    }
    if let Some(key) = attr(e, "ChangeKey") {
        item.change_key = key;
    }
}

fn parse_find_items(xml: &str) -> Vec<EwsItem> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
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
                        read_item_id(&e, item);
                    }
                } else if current.is_some() {
                    field = Some(name);
                }
            }
            Ok(Event::Empty(e)) => {
                if local_name(&e) == "ItemId" {
                    if let Some(item) = current.as_mut() {
                        read_item_id(&e, item);
                    }
                }
            }
            Ok(event @ (Event::Text(_) | Event::GeneralRef(_))) => {
                if let (Some(item), Some(f)) = (current.as_mut(), field.as_deref()) {
                    let text = crate::util::xml_event_text(event).unwrap_or_default();
                    match f {
                        "Subject" => item.subject = text,
                        "DateTimeReceived" => item.date = normalize_datetime(&text),
                        "Name" => item.from_name = text,
                        "EmailAddress" => item.from_email = text,
                        "IsRead" => item.is_read = text.eq_ignore_ascii_case("true"),
                        "FlagStatus" => item.flag_status = Some(text),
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
    reader.config_mut().trim_text(false);
    let mut buf: Vec<u8> = Vec::new();
    let mut items: Vec<EwsItem> = Vec::new();
    let mut current: Option<EwsItem> = None;
    let mut field: Option<String> = None;
    let mut recipient_kind: Option<String> = None;
    let mut recipient: Option<Address> = None;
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
                        read_item_id(&e, item);
                    }
                } else if current.is_some() {
                    if matches!(
                        name.as_str(),
                        "ToRecipients" | "CcRecipients" | "BccRecipients"
                    ) {
                        recipient_kind = Some(name.clone());
                    } else if name == "Mailbox" && recipient_kind.is_some() {
                        recipient = Some(Address::default());
                    }
                    if name == "Body" {
                        if let Some(item) = current.as_mut() {
                            item.body_is_html = attr(&e, "BodyType")
                                .is_some_and(|kind| kind.eq_ignore_ascii_case("HTML"));
                        }
                    }
                    field = Some(name);
                }
            }
            Ok(Event::Empty(e)) => {
                if local_name(&e) == "ItemId" {
                    if let Some(item) = current.as_mut() {
                        read_item_id(&e, item);
                    }
                }
            }
            Ok(event @ (Event::Text(_) | Event::GeneralRef(_))) => {
                if let (Some(item), Some(f)) = (current.as_mut(), field.as_deref()) {
                    let text = crate::util::xml_event_text(event).unwrap_or_default();
                    match f {
                        "Subject" => item.subject = text,
                        "DateTimeReceived" => item.date = normalize_datetime(&text),
                        "Body" => item.body.push_str(&text),
                        "Name" if recipient.is_some() => {
                            if let Some(address) = recipient.as_mut() {
                                address.name = text;
                            }
                        }
                        "Name" => item.from_name = text,
                        "EmailAddress" if recipient.is_some() => {
                            if let Some(address) = recipient.as_mut() {
                                address.email = text;
                            }
                        }
                        "EmailAddress" => item.from_email = text,
                        "IsRead" => item.is_read = text.eq_ignore_ascii_case("true"),
                        "FlagStatus" => item.flag_status = Some(text),
                        "MimeContent" => mime_buf.push_str(&text),
                        _ => {}
                    }
                }
            }
            Ok(Event::CData(text)) if field.as_deref() == Some("Body") => {
                if let Some(item) = current.as_mut() {
                    item.body.push_str(&String::from_utf8_lossy(text.as_ref()));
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
                if name == "Mailbox" {
                    if let (Some(item), Some(address), Some(kind)) = (
                        current.as_mut(),
                        recipient.take(),
                        recipient_kind.as_deref(),
                    ) {
                        match kind {
                            "ToRecipients" => item.to.push(address),
                            "CcRecipients" => item.cc.push(address),
                            "BccRecipients" => item.bcc.push(address),
                            _ => {}
                        }
                    }
                }
                if matches!(
                    name.as_str(),
                    "ToRecipients" | "CcRecipients" | "BccRecipients"
                ) {
                    recipient_kind = None;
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

/// One `<m:*ResponseMessage>`: its class, the returned `ItemId`, and any error.
#[derive(Debug, Default, Clone)]
struct ResponseMessage {
    success: bool,
    item_id: Option<String>,
    change_key: Option<String>,
    error: String,
}

/// Parse the `ResponseMessages` block shared by `CreateItem`, `UpdateItem` and
/// `Subscribe`.
///
/// `UpdateItem` returns one entry per `ItemChange`, in request order, and an
/// error entry carries no `ItemId` — so callers pair by index, not by id.
fn parse_response_messages(xml: &str) -> Vec<ResponseMessage> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut buf: Vec<u8> = Vec::new();
    let mut out: Vec<ResponseMessage> = Vec::new();
    let mut current: Option<ResponseMessage> = None;
    let mut field: Option<String> = None;
    let mut code = String::new();
    let mut message = String::new();

    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) => {
                let name = local_name(&e);
                if name.ends_with("ResponseMessage") {
                    let class = attr(&e, "ResponseClass").unwrap_or_default();
                    current = Some(ResponseMessage {
                        success: class.eq_ignore_ascii_case("Success"),
                        ..Default::default()
                    });
                    code.clear();
                    message.clear();
                } else if name == "ItemId" {
                    if let Some(row) = current.as_mut() {
                        row.item_id = attr(&e, "Id");
                        row.change_key = attr(&e, "ChangeKey");
                    }
                } else if current.is_some() {
                    field = Some(name);
                }
            }
            Ok(Event::Empty(e)) => {
                if local_name(&e) == "ItemId" {
                    if let Some(row) = current.as_mut() {
                        if row.item_id.is_none() {
                            row.item_id = attr(&e, "Id");
                            row.change_key = attr(&e, "ChangeKey");
                        }
                    }
                }
            }
            Ok(event @ (Event::Text(_) | Event::GeneralRef(_))) => {
                if let Some(f) = field.as_deref() {
                    let text = crate::util::xml_event_text(event).unwrap_or_default();
                    match f {
                        "ResponseCode" => code.push_str(text.trim()),
                        "MessageText" => message.push_str(text.trim()),
                        _ => {}
                    }
                }
            }
            Ok(Event::End(e)) => {
                let name = local_name_end(&e);
                if name.ends_with("ResponseMessage") {
                    if let Some(mut row) = current.take() {
                        if !row.success {
                            row.error = if !message.is_empty() {
                                message.clone()
                            } else if !code.is_empty() {
                                code.clone()
                            } else {
                                "EWS 返回了错误但没有说明原因".to_string()
                            };
                        }
                        out.push(row);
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

    out
}

fn parse_sent_ref(xml: &str) -> Result<SentRef, String> {
    let rows = parse_response_messages(xml);
    let Some(row) = rows.first() else {
        return Err("EWS 没有返回 CreateItem 的处理结果".to_string());
    };
    if !row.error.is_empty() {
        return Err(format!("EWS 发信失败: {}", row.error));
    }
    Ok(SentRef {
        item_id: row.item_id.clone().unwrap_or_default(),
        change_key: row.change_key.clone().unwrap_or_default(),
    })
}

fn normalize_datetime(raw: &str) -> String {
    time::OffsetDateTime::parse(raw, &time::format_description::well_known::Rfc3339)
        .map(crate::util::format_utc)
        .unwrap_or_else(|_| now_iso())
}

/// First `MessageText` of an EWS **error** response, if any.
///
/// EWS writes failures as `ResponseClass="Error"` plus a `MessageText`; a
/// success response never has one, so the presence of the element is enough.
fn fault_message(xml: &str) -> Option<String> {
    if !xml.contains("ResponseClass=\"Error\"") && !xml.contains("ResponseClass='Error'") {
        return None;
    }
    let text = first_tag_text(xml, "MessageText")
        .or_else(|| first_tag_text(xml, "ResponseCode"))
        .unwrap_or_else(|| "EWS 返回了未说明的协议错误".to_string());
    Some(text)
}

/// Text of the first `<tag>` / `<ns:tag>` element, prefix-agnostic.
///
/// The old implementation searched for the literal `<MessageText`, which never
/// matches EWS's `<m:MessageText>`: every protocol error fell back to a raw XML
/// dump. Matching on the *local* name fixes that for every prefix a server picks.
fn first_tag_text(xml: &str, tag: &str) -> Option<String> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut buf: Vec<u8> = Vec::new();
    let mut want = false;
    loop {
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(e)) if local_name(&e) == tag => want = true,
            Ok(event @ (Event::Text(_) | Event::GeneralRef(_))) if want => {
                let text = crate::util::xml_event_text(event)
                    .unwrap_or_default()
                    .trim()
                    .to_string();
                if !text.is_empty() {
                    return Some(text);
                }
            }
            Ok(Event::End(e)) if local_name_end(&e) == tag => want = false,
            Ok(Event::Eof) | Err(_) => return None,
            _ => {}
        }
        buf.clear();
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

    let html = item
        .body_is_html
        .then(|| item.body.clone())
        .filter(|body| !body.trim().is_empty());
    let text = match (&html, item.body.trim()) {
        (Some(html), _) => crate::util::html_to_text(html),
        (None, "") => "(无正文)".into(),
        (None, body) => body.to_string(),
    };

    Parsed {
        message_id: item.item_id.clone(),
        in_reply_to: None,
        references: vec![],
        from: Address {
            name: item.from_name.clone(),
            email: item.from_email.clone(),
        },
        to: item.to.clone(),
        cc: item.cc.clone(),
        bcc: item.bcc.clone(),
        reply_to: None,
        subject: if item.subject.is_empty() {
            "(无主题)".into()
        } else {
            item.subject.clone()
        },
        date: item.date.clone(),
        text,
        html,
        attachments: if item.has_attachments {
            vec![Attachment {
                filename: "附件".into(),
                mime: "application/octet-stream".into(),
                size: 0,
                content_id: None,
            }]
        } else {
            vec![]
        },
        // The structured fallback has no raw headers, so no bulk marker.
        bulk: false,
        list_unsubscribe: String::new(),
        list_unsubscribe_post: false,
        size: item.body.len() as u64,
        raw: None,
    }
}

pub fn flags_for(item: &EwsItem) -> Flags {
    Flags {
        seen: item.is_read,
        flagged: item.flagged(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    async fn limited_response(response: &'static str, limit: usize) -> Result<String, String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut request = BufReader::new(&mut socket);
            let mut line = String::new();
            loop {
                line.clear();
                request.read_line(&mut line).await.unwrap();
                if line == "\r\n" {
                    break;
                }
            }
            drop(request);
            socket.write_all(response.as_bytes()).await.unwrap();
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let response = client
            .get(format!("http://{address}/"))
            .send()
            .await
            .unwrap();
        let result = read_limited_text(response, limit).await;
        server.await.unwrap();
        result
    }

    #[tokio::test]
    async fn ews_response_reader_rejects_oversized_declared_bodies() {
        let error = limited_response(
            "HTTP/1.1 200 OK\r\nContent-Length: 10\r\nConnection: close\r\n\r\n0123456789",
            8,
        )
        .await
        .unwrap_err();
        assert!(error.contains("已停止读取"), "{error}");
    }

    #[tokio::test]
    async fn ews_response_reader_caps_chunked_bodies_without_content_length() {
        let error = limited_response(
            "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\n12345\r\n5\r\n67890\r\n0\r\n\r\n",
            8,
        )
        .await
        .unwrap_err();
        assert!(error.contains("已停止读取"), "{error}");
    }

    #[test]
    fn ews_endpoint_requires_tls_and_rejects_embedded_credentials() {
        let mut account: Account = serde_json::from_value(serde_json::json!({
            "id": "ews-test", "providerId": "custom", "email": "person@example.com",
            "ews": { "url": "http://mail.example.com/EWS/Exchange.asmx" }
        }))
        .unwrap();
        assert!(endpoint(&account).unwrap_err().contains("HTTPS"));
        account.ews.url = "https://user:pass@mail.example.com/EWS/Exchange.asmx".into();
        assert!(endpoint(&account).unwrap_err().contains("不能嵌入"));
        account.ews.url = "https://mail.example.com/EWS/Exchange.asmx".into();
        assert!(endpoint(&account).is_ok());
    }

    async fn probe_responses(
        responses: &[(&'static str, &'static str, String)],
    ) -> Result<(), String> {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let account: Account = serde_json::from_value(serde_json::json!({
            "id": "ews-test",
            "providerId": "custom",
            "email": "person@example.com",
            "username": "person",
            "ews": { "url": format!("http://{address}/EWS/Exchange.asmx") }
        }))
        .unwrap();
        let responses = responses.to_vec();
        let server = tokio::spawn(async move {
            for (status, challenge, body) in responses {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                let mut length = 0;
                let mut auth = String::new();
                let mut line = String::new();
                socket.read_line(&mut line).await.unwrap();
                assert!(line.starts_with("POST /EWS/Exchange.asmx "));
                loop {
                    line.clear();
                    assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") {
                            length = value.trim().parse().unwrap();
                        }
                        if name.eq_ignore_ascii_case("authorization") {
                            auth = value.trim().to_owned();
                        }
                    }
                }
                assert_eq!(auth, "Basic cGVyc29uOnBhc3N3b3Jk");
                let mut request = vec![0; length];
                socket.read_exact(&mut request).await.unwrap();
                assert!(String::from_utf8(request).unwrap().contains("<m:FindItem"));
                let response = format!("HTTP/1.1 {status}\r\n{challenge}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                socket.write_all(response.as_bytes()).await.unwrap();
            }
        });
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(3))
            .build()
            .unwrap();
        let result = test(&http, &account, &Credential::Password("password".into())).await;
        tokio::time::timeout(std::time::Duration::from_secs(3), server)
            .await
            .unwrap()
            .unwrap();
        result
    }

    #[tokio::test]
    async fn a_compatible_401_is_retried_once() {
        probe_responses(&[
            (
                "401 Unauthorized",
                "WWW-Authenticate: Basic realm=\"local\"\r\n",
                String::new(),
            ),
            ("200 OK", "", find_response("NotFlagged")),
        ])
        .await
        .unwrap();
    }

    #[test]
    fn draft_create_is_save_only_and_targets_drafts() {
        let body = create_draft_mime_body(b"Subject: hi\r\n\r\nbody");
        assert!(body.contains("MessageDisposition=\"SaveOnly\""));
        assert!(body.contains("DistinguishedFolderId Id=\"drafts\""));
        assert!(!body.contains("SendAndSaveCopy"));
    }

    #[tokio::test]
    async fn integrated_auth_only_is_reported_without_retrying() {
        let error = probe_responses(&[(
            "401 Unauthorized",
            "WWW-Authenticate: Negotiate, NTLM\r\n",
            String::new(),
        )])
        .await
        .unwrap_err();
        assert!(error.contains("Negotiate / NTLM"), "{error}");
    }

    #[tokio::test]
    async fn a_web_login_page_is_not_a_successful_ews_connection() {
        let error = probe_responses(&[("200 OK", "", "<html>Sign in</html>".into())])
            .await
            .unwrap_err();
        assert!(error.contains("Exchange.asmx"), "{error}");
    }

    #[tokio::test]
    async fn get_items_retries_without_mime_when_a_hosted_ews_server_rejects_it() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let account: Account = serde_json::from_value(serde_json::json!({
            "id": "ews-test",
            "providerId": "custom",
            "email": "person@example.com",
            "username": "person",
            "ews": { "url": format!("http://{address}/EWS/Exchange.asmx") }
        }))
        .unwrap();
        let server = tokio::spawn(async move {
            for (include_mime, body) in [
                (
                    true,
                    format!(
                        r#"<s:Envelope xmlns:s="{NS_SOAP}" xmlns:m="{NS_M}" xmlns:t="{NS_T}">
<s:Body><m:GetItemResponse><m:ResponseMessages><m:GetItemResponseMessage ResponseClass="Error">
<m:MessageText>IncludeMimeContent is not supported</m:MessageText>
<m:ResponseCode>ErrorInvalidPropertySet</m:ResponseCode>
</m:GetItemResponseMessage></m:ResponseMessages></m:GetItemResponse></s:Body></s:Envelope>"#
                    ),
                ),
                (
                    false,
                    format!(
                        r#"<s:Envelope xmlns:s="{NS_SOAP}" xmlns:m="{NS_M}" xmlns:t="{NS_T}">
<s:Body><m:GetItemResponse><m:ResponseMessages><m:GetItemResponseMessage ResponseClass="Success">
<m:ResponseCode>NoError</m:ResponseCode><m:Items><t:Message>
<t:ItemId Id="item-1" ChangeKey="key-1"/><t:Body BodyType="Text">hosted EWS body</t:Body>
</t:Message></m:Items></m:GetItemResponseMessage></m:ResponseMessages></m:GetItemResponse></s:Body></s:Envelope>"#
                    ),
                ),
            ] {
                let (socket, _) = listener.accept().await.unwrap();
                let mut socket = BufReader::new(socket);
                let mut length = 0;
                let mut line = String::new();
                socket.read_line(&mut line).await.unwrap();
                assert!(line.starts_with("POST /EWS/Exchange.asmx "));
                loop {
                    line.clear();
                    assert_ne!(socket.read_line(&mut line).await.unwrap(), 0);
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':') {
                        if name.eq_ignore_ascii_case("content-length") {
                            length = value.trim().parse().unwrap();
                        }
                    }
                }
                let mut request = vec![0; length];
                socket.read_exact(&mut request).await.unwrap();
                let request = String::from_utf8(request).unwrap();
                assert_eq!(
                    request.contains("<t:IncludeMimeContent>true</t:IncludeMimeContent>"),
                    include_mime
                );
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket
                    .get_mut()
                    .write_all(response.as_bytes())
                    .await
                    .unwrap();
            }
        });
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(3))
            .build()
            .unwrap();

        let items = get_items(
            &http,
            &account,
            &Credential::Password("password".into()),
            &["item-1".into()],
        )
        .await
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(3), server)
            .await
            .unwrap()
            .unwrap();

        assert_eq!(items.len(), 1);
        assert_eq!(items[0].item_id, "item-1");
        assert_eq!(items[0].body, "hosted EWS body");
    }

    fn find_response(flag: &str) -> String {
        format!(
            r#"<?xml version="1.0"?>
<s:Envelope xmlns:s="{NS_SOAP}"><s:Body>
<m:FindItemResponse xmlns:m="{NS_M}" xmlns:t="{NS_T}">
  <m:ResponseMessages><m:FindItemResponseMessage ResponseClass="Success">
    <m:ResponseCode>NoError</m:ResponseCode>
    <m:RootFolder><t:Items>
      <t:Message>
        <t:ItemId Id="AAMkAD==" ChangeKey="CQAAABY="/>
        <t:Subject>Quarterly</t:Subject>
        <t:DateTimeReceived>2026-11-30T09:15:00Z</t:DateTimeReceived>
        <t:IsRead>false</t:IsRead>
        <t:Flag><t:FlagStatus>{flag}</t:FlagStatus></t:Flag>
      </t:Message>
    </t:Items></m:RootFolder>
  </m:FindItemResponseMessage></m:ResponseMessages>
</m:FindItemResponse></s:Body></s:Envelope>"#
        )
    }

    fn assert_well_formed(xml: &str) {
        // `check_end_names` is on by default, so a mismatched or unclosed tag
        // surfaces here instead of as an opaque `ErrorSchemaValidation` from
        // Exchange. This is the cheapest guard against a hand-built body.
        let mut reader = Reader::from_str(xml);
        let mut buf: Vec<u8> = Vec::new();
        loop {
            match reader.read_event_into(&mut buf) {
                Ok(Event::Eof) => break,
                Ok(_) => {}
                Err(err) => panic!("SOAP body is not well formed: {err}\n{xml}"),
            }
            buf.clear();
        }
    }

    #[test]
    fn find_item_pages_use_the_server_next_offset() {
        let body = find_items_page_body("inbox", 50, 100);
        assert!(body.contains("MaxEntriesReturned=\"50\" Offset=\"100\""));

        let xml = find_response("Flagged").replace(
            "<m:RootFolder>",
            "<m:RootFolder TotalItemsInView=\"250\" IncludesLastItemInRange=\"false\" IndexedPagingOffset=\"150\">",
        );
        let page = parse_item_page(&xml, 100, 50).unwrap();
        assert_eq!(page.total, 250);
        assert_eq!(page.next_offset, Some(150));
        assert_eq!(page.items.len(), 1);
    }

    #[test]
    fn every_generated_body_is_well_formed_soap() {
        let update = update_items_body(&[FlagUpdate {
            item_id: "ID&1".into(),
            change_key: "CK1".into(),
            seen: Some(true),
            flagged: Some(false),
        }]);
        for body in [
            subscribe_body(),
            get_streaming_events_body("S1", 30),
            unsubscribe_body("S1"),
            find_items_page_body("inbox", 10, 0),
            get_items_body(&["ID1".into()]),
            create_item_mime_body(b"Subject: x\r\n\r\nbody"),
            move_item_body("ID1", "CK1", "archive"),
            move_item_to_folder_body("ID1", "CK1", "AAMkAD=="),
            find_folder_body("项目 & 归档"),
            update,
        ] {
            assert_well_formed(&envelope(&body));
        }
    }

    #[test]
    fn a_custom_folder_is_addressed_by_id_not_by_role() {
        // Every system role maps onto a distinguished id; a user-created folder
        // has none, so `MoveItem` has to send the real `FolderId`.
        assert!(move_item_body("I", "K", "trash")
            .contains(r#"<t:DistinguishedFolderId Id="deleteditems"/>"#));
        let custom = move_item_to_folder_body("I", "K", "AAMkAD==");
        assert!(custom.contains(r#"<t:FolderId Id="AAMkAD=="/>"#));
        assert!(!custom.contains("DistinguishedFolderId"));
    }

    #[test]
    fn find_folder_parses_the_id_and_display_name() {
        let xml = format!(
            r#"<?xml version="1.0"?>
<s:Envelope xmlns:s="{NS_SOAP}"><s:Body>
<m:FindFolderResponse xmlns:m="{NS_M}" xmlns:t="{NS_T}">
  <m:ResponseMessages><m:FindFolderResponseMessage ResponseClass="Success">
    <m:ResponseCode>NoError</m:ResponseCode>
    <m:RootFolder><t:Folders>
      <t:Folder><t:FolderId Id="AAMkAD1=="/><t:DisplayName>项目</t:DisplayName></t:Folder>
      <t:Folder><t:FolderId Id="AAMkAD2=="/><t:DisplayName>Invoice 2026</t:DisplayName></t:Folder>
    </t:Folders></m:RootFolder>
  </m:FindFolderResponseMessage></m:ResponseMessages>
</m:FindFolderResponse></s:Body></s:Envelope>"#
        );
        let folders = parse_folders(&xml);
        assert_eq!(folders.len(), 2);
        assert_eq!(folders[0].id, "AAMkAD1==");
        assert_eq!(folders[0].name, "项目");
        assert_eq!(folders[1].name, "Invoice 2026");
        // `Folders` (the container) must not be mistaken for a folder entry.
        assert!(folders.iter().all(|f| !f.id.is_empty()));
    }

    #[test]
    fn flagged_maps_to_a_local_star() {
        let items = parse_find_items(&find_response("Flagged"));
        assert_eq!(items.len(), 1);
        assert!(items[0].flagged());
        assert_eq!(items[0].change_key, "CQAAABY=");
        assert!(!items[0].is_read);
    }

    #[test]
    fn completed_and_unflagged_are_not_stars() {
        for status in ["NotFlagged", "Complete"] {
            let items = parse_find_items(&find_response(status));
            assert!(!items[0].flagged(), "{status} must not be a star");
        }
    }

    #[test]
    fn a_missing_flag_element_is_not_a_star() {
        assert!(!is_flagged(None));
        assert!(!EwsItem::default().flagged());
    }

    #[test]
    fn the_flag_field_uri_is_requested() {
        // Without `item:Flag` in both shapes the server never sends FlagStatus,
        // and the star silently stops syncing.
        assert!(find_items_page_body("inbox", 10, 0).contains(r#"FieldURI="item:Flag""#));
        assert!(get_items_body(&["x".into()]).contains(r#"FieldURI="item:Flag""#));
        assert!(get_items_body(&["x".into()]).contains("<t:BodyType>HTML</t:BodyType>"));
    }

    #[test]
    fn mime_content_is_requested_inside_the_item_shape() {
        let body = get_items_body(&["x".into()]);
        let shape = body
            .split_once("<m:ItemShape>")
            .unwrap()
            .1
            .split_once("</m:ItemShape>")
            .unwrap()
            .0;
        assert!(shape.contains("<t:IncludeMimeContent>true</t:IncludeMimeContent>"));
        assert!(!body.contains("<m:IncludeMimeContent>"));
    }

    #[test]
    fn ews_html_body_is_preserved_for_the_mail_reader() {
        let xml = format!(
            r#"<s:Envelope xmlns:s="{NS_SOAP}" xmlns:m="{NS_M}" xmlns:t="{NS_T}">
<s:Body><m:GetItemResponse><m:ResponseMessages><m:GetItemResponseMessage>
<m:Items><t:Message><t:ItemId Id="item-1"/>
<t:Body BodyType="HTML">&lt;table&gt;&lt;tr&gt;&lt;td&gt;Sale&lt;/td&gt;&lt;/tr&gt;&lt;/table&gt;</t:Body>
</t:Message></m:Items></m:GetItemResponseMessage></m:ResponseMessages></m:GetItemResponse>
</s:Body></s:Envelope>"#
        );
        let item = parse_get_items(&xml).remove(0);
        assert!(item.body_is_html);
        assert!(item.body.contains("<table>"));
        let parsed = to_parsed(&item);
        assert_eq!(parsed.html.as_deref(), Some(item.body.as_str()));
        assert!(parsed.text.contains("Sale"));
    }

    #[test]
    fn structured_ews_drafts_keep_to_cc_and_bcc_recipients() {
        let xml = format!(
            r#"<s:Envelope xmlns:s="{NS_SOAP}" xmlns:m="{NS_M}" xmlns:t="{NS_T}"><s:Body>
<m:GetItemResponse><m:ResponseMessages><m:GetItemResponseMessage><m:Items><t:Message><t:ItemId Id="draft-1"/>
<t:ToRecipients><t:Mailbox><t:Name>Ada</t:Name><t:EmailAddress>ada@example.com</t:EmailAddress></t:Mailbox></t:ToRecipients>
<t:CcRecipients><t:Mailbox><t:EmailAddress>cc@example.com</t:EmailAddress></t:Mailbox></t:CcRecipients>
<t:BccRecipients><t:Mailbox><t:EmailAddress>bcc@example.com</t:EmailAddress></t:Mailbox></t:BccRecipients>
</t:Message></m:Items></m:GetItemResponseMessage></m:ResponseMessages></m:GetItemResponse>
</s:Body></s:Envelope>"#
        );
        let parsed = to_parsed(&parse_get_items(&xml).remove(0));
        assert_eq!(parsed.to[0].email, "ada@example.com");
        assert_eq!(parsed.cc[0].email, "cc@example.com");
        assert_eq!(parsed.bcc[0].email, "bcc@example.com");
    }

    #[test]
    fn update_item_body_carries_flag_and_is_read() {
        let body = update_items_body(&[FlagUpdate {
            item_id: "ID1".into(),
            change_key: "CK1".into(),
            seen: Some(true),
            flagged: Some(true),
        }]);
        assert!(body.contains(r#"MessageDisposition="SaveOnly""#));
        assert!(body.contains(r#"ConflictResolution="AlwaysOverwrite""#));
        assert!(body.contains(r#"<t:FieldURI FieldURI="item:Flag"/>"#));
        assert!(body.contains("<t:FlagStatus>Flagged</t:FlagStatus>"));
        assert!(body.contains(r#"<t:FieldURI FieldURI="message:IsRead"/>"#));
        assert!(body.contains(r#"Id="ID1" ChangeKey="CK1""#));
    }

    #[test]
    fn unstarring_sends_not_flagged_and_leaves_is_read_alone() {
        let body = update_items_body(&[FlagUpdate {
            item_id: "ID2".into(),
            change_key: "CK2".into(),
            seen: None,
            flagged: Some(false),
        }]);
        assert!(body.contains("<t:FlagStatus>NotFlagged</t:FlagStatus>"));
        assert!(
            !body.contains("IsRead"),
            "a star toggle must not touch IsRead"
        );
    }

    #[test]
    fn a_row_without_a_change_key_sends_the_id_alone() {
        // An empty `ChangeKey=""` reads as a mismatch to EWS; omitting the
        // attribute is what the `AlwaysOverwrite` disposition accepts.
        let body = update_items_body(&[FlagUpdate {
            item_id: "ID3".into(),
            change_key: String::new(),
            seen: None,
            flagged: Some(true),
        }]);
        assert!(body.contains(r#"<t:ItemId Id="ID3"/>"#));
        assert!(!body.contains("ChangeKey"));
    }

    #[test]
    fn a_successful_update_returns_the_new_change_key() {
        let xml = format!(
            r#"<s:Envelope xmlns:s="{NS_SOAP}"><s:Body>
<m:UpdateItemResponse xmlns:m="{NS_M}" xmlns:t="{NS_T}">
  <m:ResponseMessages>
    <m:UpdateItemResponseMessage ResponseClass="Success">
      <m:ResponseCode>NoError</m:ResponseCode>
      <m:Items><t:Message><t:ItemId Id="ID1" ChangeKey="NEWKEY"/></t:Message></m:Items>
    </m:UpdateItemResponseMessage>
  </m:ResponseMessages>
</m:UpdateItemResponse></s:Body></s:Envelope>"#
        );
        let rows = parse_response_messages(&xml);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].success);
        assert_eq!(rows[0].change_key.as_deref(), Some("NEWKEY"));
    }

    #[test]
    fn an_error_update_reports_the_server_reason() {
        let xml = format!(
            r#"<s:Envelope xmlns:s="{NS_SOAP}"><s:Body>
<m:UpdateItemResponse xmlns:m="{NS_M}" xmlns:t="{NS_T}">
  <m:ResponseMessages>
    <m:UpdateItemResponseMessage ResponseClass="Error">
      <m:MessageText>Stale change key</m:MessageText>
      <m:ResponseCode>ErrorIrresolvableConflict</m:ResponseCode>
    </m:UpdateItemResponseMessage>
  </m:ResponseMessages>
</m:UpdateItemResponse></s:Body></s:Envelope>"#
        );
        let rows = parse_response_messages(&xml);
        assert!(!rows[0].success);
        assert_eq!(rows[0].error, "Stale change key");
    }

    #[test]
    fn create_item_sends_mime_to_sent_items() {
        let body = create_item_mime_body(b"Subject: hi\r\n\r\nbody");
        assert!(body.contains(r#"MessageDisposition="SendAndSaveCopy""#));
        assert!(body.contains(r#"<t:DistinguishedFolderId Id="sentitems"/>"#));
        assert!(body.contains("<t:MimeContent"));
        // The payload is base64, not the raw header block.
        assert!(!body.contains("Subject: hi"));
    }

    #[test]
    fn structured_fallback_splits_recipient_kinds() {
        let outgoing = Outgoing {
            from: Address {
                name: "Me".into(),
                email: "me@x.com".into(),
            },
            to: vec![Address {
                name: "A".into(),
                email: "a@x.com".into(),
            }],
            cc: vec![Address {
                name: "B".into(),
                email: "b@x.com".into(),
            }],
            bcc: vec![Address {
                name: "C".into(),
                email: "c@x.com".into(),
            }],
            subject: "S".into(),
            text: "T".into(),
            html: None,
            in_reply_to: None,
            references: vec![],
            attachments: vec![],
            message_id: None,
        };
        let body = create_item_structured_body(&outgoing);
        assert!(body.contains("<t:ToRecipients>"));
        assert!(body.contains("<t:CcRecipients>"));
        assert!(body.contains("<t:BccRecipients>"));
        assert!(body.contains(r#"BodyType="Text""#));
    }

    #[test]
    fn splitter_reassembles_frames_across_chunk_boundaries() {
        let mut splitter = StreamSplitter::new();
        // Cut in the middle of the closing tag on purpose.
        assert!(splitter
            .push(b"<soap:Envelope><soap:Body>a</soap:Env")
            .is_empty());
        assert!(splitter.pending() > 0);
        let frames = splitter.push(b"elope>");
        assert_eq!(frames.len(), 1);
        assert!(frames[0].ends_with("</soap:Envelope>"));
        assert_eq!(splitter.pending(), 0);
    }

    #[test]
    fn splitter_returns_several_frames_from_one_chunk() {
        let mut splitter = StreamSplitter::new();
        let frames =
            splitter.push(b"<soap:Envelope>1</soap:Envelope><soap:Envelope>2</soap:Envelope>");
        assert_eq!(frames.len(), 2);
    }

    #[test]
    fn streaming_batch_detects_new_mail() {
        let xml = format!(
            r#"<s:Envelope xmlns:s="{NS_SOAP}"><s:Body>
<m:GetStreamingEventsResponse xmlns:m="{NS_M}" xmlns:t="{NS_T}">
  <m:ResponseMessages><m:GetStreamingEventsResponseMessage>
    <m:Notifications>
      <t:Notification>
        <t:SubscriptionId>S1</t:SubscriptionId>
        <t:NewMailEvent><t:Watermark>W2</t:Watermark></t:NewMailEvent>
      </t:Notification>
    </m:Notifications>
    <m:ConnectionStatus>OK</m:ConnectionStatus>
  </m:GetStreamingEventsResponseMessage></m:ResponseMessages>
</m:GetStreamingEventsResponse></s:Body></s:Envelope>"#
        );
        let batch = parse_stream_batch(&xml);
        assert!(batch.has_events());
        assert_eq!(batch.events, vec!["NewMailEvent"]);
        assert_eq!(batch.watermark, "W2");
        assert!(!batch.is_closed());
    }

    #[test]
    fn an_empty_heartbeat_is_not_an_event() {
        let xml = format!(
            r#"<s:Envelope xmlns:s="{NS_SOAP}"><s:Body>
<m:GetStreamingEventsResponse xmlns:m="{NS_M}">
  <m:ResponseMessages><m:GetStreamingEventsResponseMessage>
    <m:Notifications/>
    <m:ConnectionStatus>Closed</m:ConnectionStatus>
  </m:GetStreamingEventsResponseMessage></m:ResponseMessages>
</m:GetStreamingEventsResponse></s:Body></s:Envelope>"#
        );
        let batch = parse_stream_batch(&xml);
        assert!(!batch.has_events());
        assert!(batch.is_closed());
    }

    #[test]
    fn a_dead_subscription_is_flagged_for_resubscribe() {
        let xml = format!(
            r#"<s:Envelope xmlns:s="{NS_SOAP}"><s:Body>
<m:GetStreamingEventsResponse xmlns:m="{NS_M}">
  <m:ResponseMessages><m:GetStreamingEventsResponseMessage ResponseClass="Error">
    <m:MessageText>Subscription is invalid.</m:MessageText>
    <m:ResponseCode>ErrorInvalidSubscription</m:ResponseCode>
  </m:GetStreamingEventsResponseMessage></m:ResponseMessages>
</m:GetStreamingEventsResponse></s:Body></s:Envelope>"#
        );
        assert!(parse_stream_batch(&xml).subscription_gone);
    }

    #[test]
    fn subscribe_body_asks_for_the_four_event_kinds() {
        let body = subscribe_body();
        for event in [
            "NewMailEvent",
            "ModifiedEvent",
            "DeletedEvent",
            "MovedEvent",
        ] {
            assert!(body.contains(event), "missing {event}");
        }
        assert!(body.contains(r#"<t:DistinguishedFolderId Id="inbox"/>"#));
    }

    #[test]
    fn set_cookie_headers_reduce_to_name_value_pairs() {
        assert_eq!(
            cookie_pair("exchangecookie=abc123; path=/; HttpOnly").as_deref(),
            Some("exchangecookie=abc123")
        );
        assert_eq!(cookie_pair("not-a-cookie"), None);
        assert_eq!(cookie_pair(""), None);
    }

    #[test]
    fn fault_text_is_read_through_any_namespace_prefix() {
        let xml = format!(
            r#"<s:Envelope xmlns:s="{NS_SOAP}"><s:Body>
<m:UpdateItemResponse xmlns:m="{NS_M}"><m:ResponseMessages>
<m:UpdateItemResponseMessage ResponseClass="Error">
  <m:MessageText>The specified object was not found.</m:MessageText>
  <m:ResponseCode>ErrorItemNotFound</m:ResponseCode>
</m:UpdateItemResponseMessage></m:ResponseMessages></m:UpdateItemResponse></s:Body></s:Envelope>"#
        );
        assert_eq!(
            fault_message(&xml).as_deref(),
            Some("The specified object was not found.")
        );
    }
}
