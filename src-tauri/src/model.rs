use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/* ------------------------------------------------------------------ address */

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Address {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub email: String,
}

impl Address {
    pub fn to_value(&self) -> Value {
        json!({ "name": self.name, "email": self.email })
    }
}

/* -------------------------------------------------------------------- flags */

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct Flags {
    pub seen: bool,
    pub flagged: bool,
    pub answered: bool,
    pub draft: bool,
    #[serde(default)]
    pub deleted: bool,
    pub forwarded: bool,
}

/* -------------------------------------------------------------- attachments */

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    pub filename: String,
    pub mime: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_id: Option<String>,
}

/* ------------------------------------------------------------------ contact */

/// Built-in groups. `重要VIP` and `家人` are the ones that open the fast lane
/// in [`crate::classifier`]; the rest only mean "someone I know".
pub const CONTACT_GROUPS: [&str; 4] = ["重要VIP", "家人", "工作", "默认"];

pub fn default_group() -> String {
    "默认".into()
}

/// A local address-book row.
///
/// The store is append-only JSONL, so the "table" is a flat row like any other.
/// `id` is a decimal string (`"1"`, `"2"`, …) so the file stays human-readable
/// while behaving like the `AUTOINCREMENT` key the schema asks for: it is never
/// reused and never recomputed from the current set.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Contact {
    pub id: String,
    /// Always `trim().to_lowercase()` — the natural key, one row per address.
    pub email: String,
    #[serde(default)]
    pub display_name: String,
    #[serde(default = "default_group")]
    pub group_name: String,
    #[serde(default)]
    pub note: String,
    /// `家人` and `重要VIP` default to true; a custom group keeps whatever the
    /// user picked.
    #[serde(default)]
    pub is_vip: bool,
    #[serde(default)]
    pub interaction_count: i64,
    /// Unix milliseconds.
    #[serde(default)]
    pub updated_at: i64,
}

impl Contact {
    /// VIP is implied by the group unless the caller overrode it.
    pub fn vip_for_group(group: &str) -> bool {
        matches!(group, "家人" | "重要VIP")
    }

    pub fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "email": self.email,
            "displayName": self.display_name,
            "group": self.group_name,
            "note": self.note,
            "isVip": self.is_vip,
            "interactionCount": self.interaction_count,
            "updatedAt": self.updated_at,
        })
    }
}

/* -------------------------------------------------------------------- bayes */

/// One token's spam/ham tally. `id` is the token itself, so a `put` on the same
/// token updates the row instead of appending a duplicate.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BayesToken {
    pub id: String,
    #[serde(default)]
    pub spam_count: i64,
    #[serde(default)]
    pub ham_count: i64,
}

/// Global counts: `total_spam` and `total_ham`, one row each.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BayesMeta {
    pub id: String,
    #[serde(default)]
    pub value: i64,
}

/* ------------------------------------------------------------------ message */

pub fn default_priority() -> i64 {
    crate::classifier::NORMAL
}

pub fn default_priority_source() -> String {
    "auto".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Message {
    pub id: String,
    pub account_id: String,
    pub mailbox: String,
    pub uid: u32,
    #[serde(default)]
    pub message_id: String,
    #[serde(default)]
    pub in_reply_to: Option<String>,
    #[serde(default)]
    pub references: Vec<String>,
    pub from: Address,
    #[serde(default)]
    pub to: Vec<Address>,
    #[serde(default)]
    pub cc: Vec<Address>,
    #[serde(default)]
    pub bcc: Vec<Address>,
    #[serde(default)]
    pub reply_to: Option<Address>,
    pub subject: String,
    /// RFC 3339, always UTC — safe to sort lexicographically.
    pub date: String,
    #[serde(default)]
    pub snippet: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub html: Option<String>,
    #[serde(default)]
    pub flags: Flags,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub labels: Vec<String>,
    #[serde(default)]
    pub snooze_until: Option<String>,
    #[serde(default)]
    pub folder_role: String,
    /// Unix milliseconds of the last **local** folder move (archive / trash /
    /// junk / custom) whose cloud write has not been confirmed yet.
    ///
    /// The folder a row belongs to is decided here first and pushed to the
    /// server afterwards, so a sync that runs in between still sees the message
    /// in its *old* remote folder. Without this stamp the next fetch would
    /// rewrite `folder_role` back to the server's view and the mail would jump
    /// back into the inbox a few seconds after the user archived it — the
    /// "归档后自己又回来了" report. Set on the local commit, cleared as soon as
    /// the server agrees (or the grace window in `sync::persist` expires).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_move_at: Option<i64>,
    /// Unix milliseconds of the last *local* flag change whose remote write did
    /// not land. While this is set, a sync must not let a stale server snapshot
    /// flip `seen`/`flagged` back — that is the "read it, and the unread badge
    /// returns on the next poll" bug. Cleared as soon as the server agrees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flags_updated_at: Option<i64>,
    /// Same guard for the star, tracked separately.
    ///
    /// Sharing `flags_updated_at` would couple two independent writes: starring
    /// a message whose read has not reached the server would extend the read
    /// guard (an unread-on-the-phone change would stop flowing in), and a failed
    /// star write would pin `seen` for a day. EWS returns an exact `FlagStatus`,
    /// so the star is authoritative there and only a *pending local* write may
    /// override it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flagged_updated_at: Option<i64>,
    /// Opaque transport identity when the numeric `uid` is synthesized or the
    /// server needs an opaque value for later operations. EWS stores its
    /// `ItemId`; POP3 and MAPI identities are namespaced as `pop3:uidl:` and
    /// `mapi:entry:{account_id}:` so their values cannot be confused across
    /// transports or accounts.
    /// Empty for transports that do not need it and rows written before this
    /// field existed; the next sync backfills it where the protocol allows.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub remote_id: String,
    /// EWS `ChangeKey` for `remote_id`.
    ///
    /// `UpdateItem` is a compare-and-swap: a stale key fails with
    /// `ErrorIrresolvableConflict`, so every successful write must store the key
    /// the server returned. A change made in Outlook or OWA also rotates it,
    /// which is why a failed write re-reads the item instead of retrying blind.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub change_key: String,
    /// EWS header-only fallback; retried even when the message is already indexed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub ews_body_pending: bool,
    /// IMAP summary row whose full MIME body is waiting in the background queue.
    /// The row itself is durable, so startup can resume interrupted body fetches.
    #[serde(default, skip_serializing_if = "is_false")]
    pub imap_body_pending: bool,
    /// 0 = 低优/推广/垃圾, 1 = 普通, 2 = 重要. Decided by `crate::classifier`
    /// on ingest, or by the user through `update_message_priority`.
    #[serde(default = "default_priority")]
    pub priority: i64,
    /// `"auto"` or `"manual"`. A manual row is never re-scored by a sync — the
    /// user's click outranks the heuristics, forever.
    #[serde(default = "default_priority_source")]
    pub priority_source: String,
    /// The raw message carried `List-Unsubscribe` or `Precedence: bulk`.
    ///
    /// Kept on the row (not just used once at ingest) so a later re-score — for
    /// example when the contact list changes — reaches the same verdict without
    /// re-parsing the blob.
    #[serde(default)]
    pub bulk_hint: bool,
    /// A one-time code found in the subject or the opening of the body.
    ///
    /// Extracted once at ingest (see `crate::extract::otp`), because the list
    /// wants it for every row and re-scanning every body on every render would
    /// be the only thing in the list path that touches full text.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub otp: String,
    /// Raw `List-Unsubscribe` header, when the sender shipped one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub list_unsubscribe: String,
    /// `List-Unsubscribe-Post: List-Unsubscribe=One-Click`.
    #[serde(default)]
    pub list_unsubscribe_post: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Message {
    /// True when this row can be written back by an opaque server id (EWS).
    pub fn has_remote_ref(&self) -> bool {
        !self.remote_id.is_empty()
    }

    pub fn preview(&self, max: usize) -> String {
        if !self.snippet.is_empty() {
            return self.snippet.chars().take(max).collect();
        }
        // Cut the quoted history first: a list row that previews "> 之前的内容"
        // tells the user nothing about what just arrived.
        crate::extract::clean_snippet(&self.text, max)
    }

    /// The `List-Unsubscribe` targets as the reader needs them.
    pub fn unsubscribe(&self) -> Value {
        let (url, mail) = crate::extract::unsubscribe_targets(&self.list_unsubscribe);
        json!({
            "url": url,
            "mailto": mail,
            "oneClick": self.list_unsubscribe_post,
        })
    }

    /// Header block used in AI prompts.
    pub fn prompt_header(&self, index: usize) -> String {
        let from = if self.from.name.is_empty() {
            self.from.email.clone()
        } else {
            format!("{} <{}>", self.from.name, self.from.email)
        };
        let to = self
            .to
            .iter()
            .map(|a| a.email.clone())
            .collect::<Vec<_>>()
            .join(", ");
        format!(
            "#{index} | From: {from} | To: {to} | Date: {} | Subject: {}",
            self.date, self.subject
        )
    }

    pub fn to_value(&self) -> Value {
        json!({
            "id": self.id,
            "accountId": self.account_id,
            "mailbox": self.mailbox,
            "uid": self.uid,
            "messageId": self.message_id,
            "inReplyTo": self.in_reply_to,
            "references": self.references,
            "replyTo": self.reply_to.as_ref().map(|a| a.to_value()),
            "bcc": self.bcc.iter().map(|a| a.to_value()).collect::<Vec<_>>(),
            "remoteId": self.remote_id,
            "changeKey": self.change_key,
            "from": self.from.to_value(),
            "to": self.to.iter().map(|a| a.to_value()).collect::<Vec<_>>(),
            "cc": self.cc.iter().map(|a| a.to_value()).collect::<Vec<_>>(),
            "subject": self.subject,
            "date": self.date,
            "snippet": self.preview(200),
            "text": self.text,
            "html": self.html,
            "flags": self.flags,
            "size": self.size,
            "attachments": self.attachments,
            "labels": self.labels,
            "folderRole": self.folder_role,
            "priority": self.priority,
            "prioritySource": self.priority_source,
            "otp": self.otp,
            "bodyPending": self.ews_body_pending || self.imap_body_pending,
            "unsubscribe": self.unsubscribe(),
        })
    }
}

/* ------------------------------------------------------------------ account */

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub port: u16,
    /// Implicit TLS from the first byte (465). `false` means STARTTLS (587).
    #[serde(default)]
    pub secure: bool,
    /// No TLS at all. Only for a relay on localhost or a trusted LAN — some
    /// corporate and test relays never offer STARTTLS.
    #[serde(default)]
    pub plain: bool,
    /// Accept a self-signed or hostname-mismatched certificate. Needed for
    /// in-house servers with a private CA; off by default.
    #[serde(default)]
    pub insecure: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EwsConfig {
    #[serde(default)]
    pub url: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OauthTokens {
    #[serde(default, with = "crate::secret")]
    pub access_token: String,
    #[serde(default, with = "crate::secret::option")]
    pub refresh_token: Option<String>,
    /// Unix milliseconds.
    #[serde(default)]
    pub expires_at: i64,
    #[serde(default)]
    pub scope: String,
}

impl OauthTokens {
    pub fn is_fresh(&self) -> bool {
        !self.access_token.is_empty() && self.expires_at > crate::util::now_ms() + 30_000
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: String,
    pub provider_id: String,
    pub email: String,
    #[serde(default)]
    pub display_name: String,
    /// "oauth2" | "password"
    #[serde(default = "default_auth")]
    pub auth: String,
    #[serde(default)]
    pub username: String,
    /// Write-only: never leaves the process.
    #[serde(
        default,
        skip_serializing_if = "String::is_empty",
        with = "crate::secret"
    )]
    pub password: String,
    #[serde(default)]
    pub oauth: Option<OauthTokens>,
    #[serde(default)]
    pub oauth_provider: Option<String>,
    /// Validated OIDC `sub` claim. Kept private and used to bind a stored
    /// OAuth mailbox to the same issuer subject rather than email alone.
    #[serde(default)]
    pub oauth_subject: String,
    #[serde(default)]
    pub imap: ServerConfig,
    #[serde(default)]
    pub smtp: ServerConfig,
    #[serde(default)]
    pub pop3: ServerConfig,
    #[serde(default)]
    pub ews: EwsConfig,
    /// "imap" | "pop3" | "ews"
    #[serde(default = "default_transport")]
    pub transport: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub signature: String,
    /// Additional From addresses the server allows this account to send as.
    /// Never invented: the user types them, and the server rejects a bad one.
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub last_sync_at: Option<String>,
    #[serde(default = "default_status")]
    pub status: String,
    #[serde(default)]
    pub status_message: String,
    #[serde(default)]
    pub created_at: String,
}

fn default_auth() -> String {
    "password".into()
}
fn default_transport() -> String {
    "imap".into()
}
fn default_status() -> String {
    "ok".into()
}

impl Account {
    pub fn has_password(&self) -> bool {
        !self.password.is_empty()
    }

    pub fn usable_transport(&self) -> &str {
        match self.transport.as_str() {
            "pop3" => "pop3",
            "ews" => "ews",
            "mapi" => "mapi",
            _ => "imap",
        }
    }

    /// Everything the browser is allowed to see. Secrets are reduced to booleans.
    pub fn to_public(&self) -> Value {
        let preset = crate::mail::providers::provider_by_id(&self.provider_id);
        json!({
            "id": self.id,
            "providerId": self.provider_id,
            "providerName": preset.name,
            "providerColor": if self.color.is_empty() { preset.color } else { self.color.clone() },
            "email": self.email,
            "displayName": if self.display_name.is_empty() { self.email.clone() } else { self.display_name.clone() },
            "auth": self.auth,
            "username": self.username,
            "oauthProvider": self.oauth_provider,
            "transport": self.transport,
            "capabilities": self.capabilities,
            "signature": self.signature,
            "aliases": self.aliases,
            "lastSyncAt": self.last_sync_at,
            "status": self.status,
            "statusMessage": self.status_message,
            "createdAt": self.created_at,
            "servers": {
                "imap": format!("{}:{}", self.imap.host, self.imap.port),
                "smtp": format!("{}:{}", self.smtp.host, self.smtp.port),
                "pop3": format!("{}:{}", self.pop3.host, self.pop3.port),
                "ews": self.ews.url,
            },
            "credentials": {
                "mode": self.auth,
                "passwordConfigured": self.has_password(),
                "tokenValid": self.oauth.as_ref().map(|o| o.is_fresh()).unwrap_or(self.auth != "oauth2"),
            },
        })
    }
}

/* ------------------------------------------------------------ sync cursor */

/// Where one mailbox's incremental sync stands.
///
/// IMAP UIDs are only stable inside a single `UIDVALIDITY`: when the server
/// bumps it (mailbox recreated, message store rebuilt, some migrations), the
/// numbers restart and every stored UID becomes meaningless. Persisting the
/// validity next to the cursor is what lets the sync notice that and re-seed
/// instead of asking for `UID <huge>:*` forever and never seeing new mail.
///
/// One row per `{account}::{mailbox wire name}`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MailboxState {
    pub id: String,
    pub account_id: String,
    /// Wire name, exactly as stored on `Message.mailbox`.
    pub mailbox: String,
    /// `UIDVALIDITY` from the server's last `SELECT` (0 = never seen).
    #[serde(default)]
    pub uid_validity: u32,
    /// Highest UID written to the local store for this mailbox.
    #[serde(default)]
    pub last_uid: u32,
    #[serde(default)]
    pub updated: String,
}

impl MailboxState {
    pub fn key(account_id: &str, mailbox: &str) -> String {
        format!("{account_id}::{mailbox}")
    }
}

/* -------------------------------------------------------------------- draft */

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Draft {
    pub id: String,
    pub account_id: String,
    #[serde(default)]
    pub to: String,
    #[serde(default)]
    pub cc: String,
    #[serde(default)]
    pub bcc: String,
    #[serde(default)]
    pub subject: String,
    #[serde(default)]
    pub body: String,
    #[serde(default)]
    pub html: String,
    /// Local attachment bytes so drafts survive process restart.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub attachments: Vec<DraftAttachment>,
    #[serde(default)]
    pub mode: String,
    #[serde(default)]
    pub thread_id: Option<String>,
    #[serde(default)]
    pub reply_message_id: Option<String>,
    #[serde(default)]
    pub account_alias: String,
    #[serde(default)]
    pub in_reply_to: Option<String>,
    #[serde(default)]
    pub references: Vec<String>,
    #[serde(default)]
    pub updated_at: String,
    /// Identity of a server-side draft being edited. Local drafts leave these empty.
    #[serde(default)]
    pub remote_id: String,
    #[serde(default)]
    pub remote_change_key: String,
    #[serde(default)]
    pub remote_mailbox: String,
    #[serde(default)]
    pub remote_uid: u32,
    #[serde(default)]
    pub remote_message_id: String,
    #[serde(default)]
    pub message_local_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DraftAttachment {
    pub filename: String,
    #[serde(default)]
    pub mime: String,
    /// Base64-encoded bytes; the composer caps their decoded total at 50 MB.
    #[serde(default)]
    pub data: String,
}

/* ---------------------------------------------------------- scheduled mail */

/// A message the user queued with "定时发送".
///
/// The full send payload is kept as JSON so the scheduler does not have to know
/// about `api::SendRequest` internals — it deserialises the value back into that
/// request at delivery time. Attachments therefore travel base64-encoded in the
/// store, which is why scheduling is capped at the same 50 MB as a normal send.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduledMail {
    pub id: String,
    pub account_id: String,
    /// RFC 3339, UTC.
    #[serde(default)]
    pub send_at: String,
    #[serde(default)]
    pub payload: Value,
    #[serde(default)]
    pub created_at: String,
    /// "pending" | "failed"
    #[serde(default)]
    pub status: String,
    #[serde(default)]
    pub last_error: String,
}

/* ------------------------------------------------------------------- thread */

#[derive(Debug, Clone)]
pub struct Thread {
    pub id: String,
    pub account_id: String,
    pub subject: String,
    pub messages: Vec<Message>,
    pub participants: Vec<Address>,
    pub last_date: String,
    pub unread: bool,
    pub starred: bool,
    pub has_attachments: bool,
    pub labels: Vec<String>,
    pub folder_role: String,
}

impl Thread {
    /// List-view projection: no bodies, just what a row needs.
    pub fn summary(&self) -> Value {
        self.summary_with_unread(|_| true)
    }

    pub fn summary_with_unread(&self, eligible: impl Fn(&Message) -> bool) -> Value {
        let last = self.messages.last();
        let unread_ids: Vec<_> = self
            .messages
            .iter()
            .filter(|m| !m.flags.seen && eligible(m))
            .map(|m| &m.id)
            .collect();
        json!({
            "id": self.id,
            "accountId": self.account_id,
            "subject": if self.subject.is_empty() { "(无主题)".to_string() } else { self.subject.clone() },
            "snippet": last.map(|m| m.preview(180)).unwrap_or_default(),
            "bodyPending": last.is_some_and(|m| m.ews_body_pending || m.imap_body_pending),
            // The list shows a "复制：849201" chip on rows that carry a code, so
            // the summary has to carry it too — the row never fetches the body.
            "otp": last.map(|m| m.otp.clone()).unwrap_or_default(),
            "participants": self.participants.iter().take(4).map(|a| a.to_value()).collect::<Vec<_>>(),
            "participantCount": self.participants.len(),
            "lastDate": self.last_date,
            "firstDate": self.messages.first().map(|m| m.date.clone()),
            "messageCount": self.messages.len(),
            // Store id of the last message: bulk list actions (mark read,
            // archive, delete) target it without a per-thread detail fetch.
            "lastMessageId": last.map(|m| m.id.clone()).unwrap_or_default(),
            // Every child's store id. A thread action (archive / delete / move)
            // has to re-file *all* of it: sending only the newest message left
            // the older replies in the inbox, so the conversation reappeared in
            // the list it was just removed from.
            "messageIds": self.messages.iter().map(|m| m.id.clone()).collect::<Vec<_>>(),
            "trashMessageIds": self.messages.iter()
                .filter(|m| m.folder_role.eq_ignore_ascii_case("trash"))
                .map(|m| m.id.clone()).collect::<Vec<_>>(),
            "unread": !unread_ids.is_empty(),
            "unreadCount": unread_ids.len(),
            // Exact ids of the unread children: opening the thread (or 全选 →
            // 标为已读) submits all of them in one call. Sending only the last
            // message left the earlier ones unread, so the thread stayed
            // unread and the sidebar badge never cleared.
            "unreadMessageIds": unread_ids,
            "starred": self.starred,
            "hasAttachments": self.has_attachments,
            "labels": self.labels,
            "folderRole": self.folder_role,
            "isLastFromMe": last.map(|m| m.flags.answered).unwrap_or(false),
            // Thread-level priority is the loudest child: a reply that matters
            // makes the whole conversation worth surfacing, and a thread is
            // only "低优" when nothing in it is normal or important.
            "priority": self.priority(),
        })
    }

    /// Highest priority across the thread (2 > 1 > 0).
    pub fn priority(&self) -> i64 {
        self.messages
            .iter()
            .map(|m| m.priority)
            .max()
            .unwrap_or(crate::classifier::NORMAL)
    }

    pub fn detail(&self) -> Value {
        json!({
            "id": self.id,
            "accountId": self.account_id,
            "subject": if self.subject.is_empty() { "(无主题)".to_string() } else { self.subject.clone() },
            "participants": self.participants.iter().map(|a| a.to_value()).collect::<Vec<_>>(),
            "messages": self.messages.iter().map(|m| m.to_value()).collect::<Vec<_>>(),
            "labels": self.labels,
            "folderRole": self.folder_role,
            "unread": self.unread,
            "starred": self.starred,
        })
    }

    pub fn last_message(&self) -> Option<&Message> {
        self.messages.last()
    }
}

/* --------------------------------------------------------------- ai results */

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct ThreadSummary {
    #[serde(default)]
    pub tldr: String,
    #[serde(default)]
    pub language: String,
    #[serde(default)]
    pub conclusions: Vec<String>,
    #[serde(default)]
    pub open_questions: Vec<String>,
    #[serde(default)]
    pub deadlines: Vec<Deadline>,
    #[serde(default)]
    pub next_action_for_user: String,
    #[serde(default)]
    pub sentiment: String,
    #[serde(default)]
    pub topics: Vec<String>,
    #[serde(default)]
    pub message_count: usize,
    #[serde(default)]
    pub generated_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Deadline {
    #[serde(default)]
    pub what: String,
    #[serde(default)]
    pub due: String,
    #[serde(default)]
    pub owner: String,
    #[serde(default)]
    pub confidence: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Task {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub detail: String,
    #[serde(default)]
    pub due: Option<String>,
    #[serde(default)]
    pub owner: Option<String>,
    #[serde(default = "normal_priority")]
    pub priority: String,
    #[serde(default)]
    pub source: Option<String>,
    #[serde(default)]
    pub done: bool,
}

fn normal_priority() -> String {
    "normal".into()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct TaskList {
    pub tasks: Vec<Task>,
    pub generated_at: String,
}
