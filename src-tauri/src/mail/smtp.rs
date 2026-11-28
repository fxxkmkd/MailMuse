//! SMTP send (blocking).
//!
//! We hand-build the RFC 5322 message (see `mime::render`) and let lettre do
//! only the transport part. That keeps threading headers, Message-ID and MIME
//! boundaries under our control instead of the library's builder.

use std::time::Duration;

use lettre::address::{Address as LAddress, Envelope};
use lettre::transport::smtp::authentication::{Credentials, Mechanism};
use lettre::transport::smtp::client::{Tls, TlsParameters};
use lettre::{SmtpTransport, Transport};

use crate::mail::imap::Credential;
use crate::model::Account;

fn transport(acc: &Account, cred: &Credential) -> Result<SmtpTransport, String> {
    if acc.smtp.host.is_empty() {
        return Err("该账号没有配置 SMTP 服务器地址".into());
    }
    let user = if acc.username.is_empty() { acc.email.clone() } else { acc.username.clone() };

    let (secret, oauth) = match cred {
        Credential::Password(p) => (p.clone(), false),
        Credential::OAuth(t) => (t.clone(), true),
    };

    let builder = if acc.smtp.plain {
        // Explicitly unencrypted: localhost relays and MailHog-style test servers.
        SmtpTransport::builder_dangerous(acc.smtp.host.as_str())
            .port(acc.smtp.port)
            .tls(Tls::None)
    } else if acc.smtp.secure {
        SmtpTransport::relay(acc.smtp.host.as_str())
            .map_err(|e| format!("SMTP 配置失败: {e}"))?
            .port(acc.smtp.port)
    } else {
        let params = TlsParameters::new(acc.smtp.host.clone())
            .map_err(|e| format!("TLS 参数失败: {e}"))?;
        SmtpTransport::builder_dangerous(acc.smtp.host.as_str())
            .port(acc.smtp.port)
            .tls(Tls::Required(params))
    };

    let mut builder = builder
        .credentials(Credentials::new(user, secret))
        .timeout(Some(Duration::from_secs(45)));

    if oauth {
        builder = builder.authentication(vec![Mechanism::Xoauth2]);
    }

    Ok(builder.build())
}

/// Send a rendered message. Returns the server's queue response text.
pub fn send(acc: &Account, cred: &Credential, outgoing: &crate::mail::mime::Outgoing) -> Result<String, String> {
    let raw = crate::mail::mime::render(outgoing);

    let from_addr: LAddress = outgoing
        .from
        .email
        .parse()
        .map_err(|e| format!("发件人地址无效: {e}"))?;

    let mut recipients: Vec<LAddress> = Vec::new();
    for email in outgoing.envelope_recipients() {
        let addr: LAddress = email.parse().map_err(|e| format!("收件人地址无效 ({email}): {e}"))?;
        recipients.push(addr);
    }
    if recipients.is_empty() {
        return Err("至少需要一个收件人".into());
    }

    let envelope = Envelope::new(Some(from_addr), recipients).map_err(|e| format!("信封构造失败: {e}"))?;
    let mailer = transport(acc, cred)?;
    let response = mailer.send_raw(&envelope, &raw).map_err(|e| format!("发送失败: {e}"))?;
    let parts: Vec<&str> = response.message().collect();
    Ok(parts.join(" "))
}

#[allow(dead_code)]
pub fn test(acc: &Account, cred: &Credential) -> Result<(), String> {
    let mailer = transport(acc, cred)?;
    mailer
        .test_connection()
        .map_err(|e| format!("SMTP 连接测试失败: {e}"))?;
    Ok(())
}
