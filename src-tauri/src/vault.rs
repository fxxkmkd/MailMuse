//! Cross-platform local-data encryption and vault policy.
//!
//! The data key is random. Convenient mode stores it in the OS credential
//! manager; Portable and Strict wrap it with a key derived from a master
//! password using Argon2id. Records and blobs use XChaCha20-Poly1305 with
//! random nonces and context-specific associated data.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock, RwLock};
use std::time::Instant;

use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use chacha20poly1305::aead::{Aead, Payload};
use chacha20poly1305::{KeyInit, XChaCha20Poly1305, XNonce};
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

const META_FILE: &str = "vault.json";
const FORMAT_VERSION: u32 = 1;
const CIPHER_MAGIC: &[u8; 4] = b"MMV1";
const KEYRING_SERVICE: &str = "MailMuse.LocalVault";
const SALT_BYTES: usize = 16;
const NONCE_BYTES: usize = 24;
// RFC 9106's memory-constrained Argon2id profile: 64 MiB, three passes.
const ARGON_MEMORY_KIB: u32 = 65_536;
const ARGON_ITERATIONS: u32 = 3;
const ARGON_LANES: u32 = 4;
const STRICT_IDLE_SECS: u64 = 300;

static DATA_KEY: OnceLock<RwLock<Option<Zeroizing<[u8; 32]>>>> = OnceLock::new();
static RUNTIME_VAULT_REQUIRED: AtomicBool = AtomicBool::new(false);

fn key_slot() -> &'static RwLock<Option<Zeroizing<[u8; 32]>>> {
    DATA_KEY.get_or_init(|| RwLock::new(None))
}

fn install_key(key: [u8; 32]) {
    *key_slot().write().unwrap_or_else(|e| e.into_inner()) = Some(Zeroizing::new(key));
}

fn clear_key() {
    *key_slot().write().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn has_key() -> bool {
    key_slot()
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .is_some()
}

/// Runtime writes are refused until the user has selected a protected vault.
/// Unit tests that construct stores without starting the application retain
/// the legacy behavior.
#[cfg(not(test))]
pub fn enable_runtime_policy() {
    RUNTIME_VAULT_REQUIRED.store(true, Ordering::Release);
}

pub fn writes_allowed() -> bool {
    !RUNTIME_VAULT_REQUIRED.load(Ordering::Acquire) || has_key()
}

pub fn encrypt(plain: &[u8], aad: &[u8]) -> Result<Vec<u8>, String> {
    let guard = key_slot().read().unwrap_or_else(|e| e.into_inner());
    let key = guard
        .as_ref()
        .ok_or_else(|| "本地保险库尚未解锁".to_string())?;
    encrypt_with_key(key, plain, aad)
}

fn encrypt_with_key(key: &[u8; 32], plain: &[u8], aad: &[u8]) -> Result<Vec<u8>, String> {
    let cipher =
        XChaCha20Poly1305::new_from_slice(key).map_err(|_| "本地加密密钥无效".to_string())?;
    let mut nonce = [0u8; NONCE_BYTES];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let sealed = cipher
        .encrypt(XNonce::from_slice(&nonce), Payload { msg: plain, aad })
        .map_err(|_| "无法加密本地数据".to_string())?;
    let mut output = Vec::with_capacity(CIPHER_MAGIC.len() + nonce.len() + sealed.len());
    output.extend_from_slice(CIPHER_MAGIC);
    output.extend_from_slice(&nonce);
    output.extend_from_slice(&sealed);
    Ok(output)
}

pub fn decrypt(stored: &[u8], aad: &[u8]) -> Result<Vec<u8>, String> {
    let guard = key_slot().read().unwrap_or_else(|e| e.into_inner());
    let key = guard
        .as_ref()
        .ok_or_else(|| "本地保险库尚未解锁".to_string())?;
    decrypt_with_key(key, stored, aad)
}

fn decrypt_with_key(key: &[u8; 32], stored: &[u8], aad: &[u8]) -> Result<Vec<u8>, String> {
    let body = stored
        .strip_prefix(CIPHER_MAGIC)
        .ok_or_else(|| "本地加密数据格式无效".to_string())?;
    if body.len() < NONCE_BYTES + 16 {
        return Err("本地加密数据不完整".into());
    }
    let cipher =
        XChaCha20Poly1305::new_from_slice(key).map_err(|_| "本地加密密钥无效".to_string())?;
    cipher
        .decrypt(
            XNonce::from_slice(&body[..NONCE_BYTES]),
            Payload {
                msg: &body[NONCE_BYTES..],
                aad,
            },
        )
        .map_err(|_| "主密码错误或本地数据校验失败".into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SecurityLevel {
    Convenient,
    Portable,
    Strict,
}

impl SecurityLevel {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "convenient" => Ok(Self::Convenient),
            "portable" => Ok(Self::Portable),
            "strict" => Ok(Self::Strict),
            _ => Err("安全等级无效".into()),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Convenient => "convenient",
            Self::Portable => "portable",
            Self::Strict => "strict",
        }
    }

    fn needs_password(self) -> bool {
        matches!(self, Self::Portable | Self::Strict)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct VaultMetadata {
    format_version: u32,
    level: SecurityLevel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    argon_memory_kib: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    argon_iterations: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    argon_lanes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    salt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wrap_nonce: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wrapped_key: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VaultStatus {
    SetupRequired,
    Locked,
    Unlocked,
    CredentialUnavailable,
    InvalidMetadata,
}

impl VaultStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SetupRequired => "setup_required",
            Self::Locked => "locked",
            Self::Unlocked => "unlocked",
            Self::CredentialUnavailable => "credential_unavailable",
            Self::InvalidMetadata => "invalid_metadata",
        }
    }
}

pub struct VaultController {
    data_dir: PathBuf,
    metadata: Mutex<Option<VaultMetadata>>,
    status: Mutex<VaultStatus>,
    last_activity: Mutex<Instant>,
}

impl VaultController {
    pub fn load(data_dir: &Path) -> Self {
        #[cfg(not(test))]
        enable_runtime_policy();
        clear_key();
        let path = data_dir.join(META_FILE);
        let controller = if !path.exists() {
            Self {
                data_dir: data_dir.to_path_buf(),
                metadata: Mutex::new(None),
                status: Mutex::new(VaultStatus::SetupRequired),
                last_activity: Mutex::new(Instant::now()),
            }
        } else {
            match std::fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<VaultMetadata>(&bytes).ok())
                .filter(|meta| meta.format_version == FORMAT_VERSION)
            {
                Some(metadata) => Self {
                    data_dir: data_dir.to_path_buf(),
                    metadata: Mutex::new(Some(metadata)),
                    status: Mutex::new(VaultStatus::Locked),
                    last_activity: Mutex::new(Instant::now()),
                },
                None => Self {
                    data_dir: data_dir.to_path_buf(),
                    metadata: Mutex::new(None),
                    status: Mutex::new(VaultStatus::InvalidMetadata),
                    last_activity: Mutex::new(Instant::now()),
                },
            }
        };
        if controller.status() == VaultStatus::Locked
            && controller.level() == Some(SecurityLevel::Convenient)
            && controller.unlock_convenient().is_err()
        {
            *controller.status.lock().unwrap_or_else(|e| e.into_inner()) =
                VaultStatus::CredentialUnavailable;
        }
        controller
    }

    pub fn status(&self) -> VaultStatus {
        *self.status.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn level(&self) -> Option<SecurityLevel> {
        self.metadata
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|meta| meta.level)
    }

    pub fn is_unlocked(&self) -> bool {
        self.status() == VaultStatus::Unlocked && has_key()
    }

    pub fn public_view(&self) -> serde_json::Value {
        serde_json::json!({
            "status": self.status().as_str(),
            "level": self.level().map(SecurityLevel::as_str),
            "portable": self.level().is_some_and(|level| level.needs_password()),
            "idleLockSeconds": if self.level() == Some(SecurityLevel::Strict) { STRICT_IDLE_SECS } else { 0 },
        })
    }

    pub fn setup(&self, level_name: &str, password: Option<&str>) -> Result<(), String> {
        if self.status() != VaultStatus::SetupRequired {
            return Err("本地保险库已经设置".into());
        }
        let level = SecurityLevel::parse(level_name)?;
        let mut data_key = Zeroizing::new([0u8; 32]);
        rand::rngs::OsRng.fill_bytes(data_key.as_mut());
        let metadata = self.wrap_key(level, &data_key, password)?;
        if level == SecurityLevel::Convenient {
            self.store_keychain(&data_key)?;
        }
        if let Err(write_error) = self.write_metadata(&metadata) {
            if level == SecurityLevel::Convenient {
                if let Err(cleanup_error) = self.delete_keychain() {
                    return Err(format!(
                        "无法保存保险库配置：{write_error}；新建的凭据也未能清理：{cleanup_error}"
                    ));
                }
            }
            return Err(format!("无法保存保险库配置：{write_error}"));
        }
        install_key(*data_key);
        *self.metadata.lock().unwrap_or_else(|e| e.into_inner()) = Some(metadata);
        self.mark_unlocked();
        Ok(())
    }

    pub fn unlock(&self, password: Option<&str>) -> Result<(), String> {
        match self.status() {
            VaultStatus::Unlocked => return Ok(()),
            VaultStatus::SetupRequired => return Err("请先设置本地保险库".into()),
            VaultStatus::InvalidMetadata => return Err("保险库配置文件损坏，原数据已保留".into()),
            _ => {}
        }
        let metadata = self
            .metadata
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| "保险库配置缺失".to_string())?;
        let key = if metadata.level == SecurityLevel::Convenient {
            self.load_keychain()?
        } else {
            unwrap_password_key(&metadata, password.ok_or("请输入主密码")?)?
        };
        install_key(key);
        self.mark_unlocked();
        Ok(())
    }

    pub fn change_level(&self, level_name: &str, password: Option<&str>) -> Result<(), String> {
        if !self.is_unlocked() {
            return Err("请先解锁本地保险库".into());
        }
        let level = SecurityLevel::parse(level_name)?;
        let current = self
            .metadata
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| "保险库配置缺失".to_string())?;
        if current.level == level
            && (!level.needs_password() || password.map_or(true, str::is_empty))
        {
            return Ok(());
        }
        let current_key = Zeroizing::new(
            key_slot()
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .map(|key| **key)
                .ok_or_else(|| "本地保险库尚未解锁".to_string())?,
        );
        let metadata = self.wrap_key(level, &current_key, password)?;
        if level == SecurityLevel::Convenient {
            self.store_keychain(&current_key)?;
        }
        if let Err(write_error) = self.write_metadata(&metadata) {
            if level == SecurityLevel::Convenient {
                if let Err(cleanup_error) = self.delete_keychain() {
                    return Err(format!(
                        "无法保存保险库配置：{write_error}；新建的凭据也未能清理：{cleanup_error}"
                    ));
                }
            }
            return Err(format!("无法保存保险库配置：{write_error}"));
        }
        if current.level == SecurityLevel::Convenient {
            if let Err(delete_error) = self.delete_keychain() {
                if let Err(rollback_error) = self.write_metadata(&current) {
                    // The new metadata is committed, and the old credential
                    // may still exist. Keep memory aligned with the durable
                    // password-wrapped metadata and make the partial result
                    // explicit to the caller.
                    *self.metadata.lock().unwrap_or_else(|e| e.into_inner()) =
                        Some(metadata.clone());
                    self.mark_unlocked();
                    return Err(format!(
                        "安全等级已切换，但系统凭据库中的旧密钥未能删除（{delete_error}），且配置回滚失败（{rollback_error}）。请保留新主密码并检查凭据库。"
                    ));
                }
                return Err(format!(
                    "无法删除系统凭据库中的旧密钥，安全等级未更改：{delete_error}"
                ));
            }
        }
        *self.metadata.lock().unwrap_or_else(|e| e.into_inner()) = Some(metadata);
        self.mark_unlocked();
        Ok(())
    }

    pub fn lock(&self) {
        clear_key();
        if self.level().is_some() {
            *self.status.lock().unwrap_or_else(|e| e.into_inner()) = VaultStatus::Locked;
        }
    }

    pub fn touch(&self) {
        *self.last_activity.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
    }

    pub fn strict_idle_expired(&self) -> bool {
        self.is_unlocked()
            && self.level() == Some(SecurityLevel::Strict)
            && self
                .last_activity
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .elapsed()
                >= std::time::Duration::from_secs(STRICT_IDLE_SECS)
    }

    fn mark_unlocked(&self) {
        *self.status.lock().unwrap_or_else(|e| e.into_inner()) = VaultStatus::Unlocked;
        self.touch();
    }

    fn wrap_key(
        &self,
        level: SecurityLevel,
        key: &[u8; 32],
        password: Option<&str>,
    ) -> Result<VaultMetadata, String> {
        let mut metadata = VaultMetadata {
            format_version: FORMAT_VERSION,
            level,
            argon_memory_kib: None,
            argon_iterations: None,
            argon_lanes: None,
            salt: None,
            wrap_nonce: None,
            wrapped_key: None,
        };
        if level.needs_password() {
            let password = password.ok_or("请设置主密码")?;
            validate_password(password)?;
            let mut salt = [0u8; SALT_BYTES];
            rand::rngs::OsRng.fill_bytes(&mut salt);
            metadata.salt = Some(base64::engine::general_purpose::STANDARD.encode(salt));
            metadata.argon_memory_kib = Some(ARGON_MEMORY_KIB);
            metadata.argon_iterations = Some(ARGON_ITERATIONS);
            metadata.argon_lanes = Some(ARGON_LANES);
            let mut wrapping_key = Zeroizing::new([0u8; 32]);
            derive_key(
                password,
                &salt,
                ARGON_MEMORY_KIB,
                ARGON_ITERATIONS,
                ARGON_LANES,
                &mut wrapping_key,
            )?;
            let cipher = XChaCha20Poly1305::new_from_slice(wrapping_key.as_ref())
                .map_err(|_| "主密码密钥无效".to_string())?;
            let mut nonce = [0u8; NONCE_BYTES];
            rand::rngs::OsRng.fill_bytes(&mut nonce);
            let wrapped = cipher
                .encrypt(
                    XNonce::from_slice(&nonce),
                    Payload {
                        msg: key,
                        aad: &key_wrap_aad(&metadata),
                    },
                )
                .map_err(|_| "无法保护本地数据密钥".to_string())?;
            metadata.wrap_nonce = Some(base64::engine::general_purpose::STANDARD.encode(nonce));
            metadata.wrapped_key = Some(base64::engine::general_purpose::STANDARD.encode(wrapped));
        }
        Ok(metadata)
    }

    fn write_metadata(&self, metadata: &VaultMetadata) -> Result<(), String> {
        use std::io::Write;
        let path = self.data_dir.join(META_FILE);
        let tmp = self
            .data_dir
            .join(format!(".vault-{}.tmp", crate::util::new_id("v")));
        let bytes = serde_json::to_vec_pretty(metadata).map_err(|e| e.to_string())?;
        let write_result = (|| -> Result<(), String> {
            let mut options = std::fs::OpenOptions::new();
            options.create_new(true).write(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::OpenOptionsExt;
                options.mode(0o600);
            }
            let mut file = options.open(&tmp).map_err(|e| e.to_string())?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                file.set_permissions(std::fs::Permissions::from_mode(0o600))
                    .map_err(|e| e.to_string())?;
            }
            file.write_all(&bytes).map_err(|e| e.to_string())?;
            file.sync_all().map_err(|e| e.to_string())
        })();
        if let Err(error) = write_result {
            let _ = std::fs::remove_file(&tmp);
            return Err(error);
        }
        if let Err(error) = std::fs::rename(&tmp, &path) {
            let _ = std::fs::remove_file(&tmp);
            return Err(error.to_string());
        }
        Ok(())
    }

    fn credential_user(&self) -> String {
        let mut digest = Sha256::new();
        digest.update(
            std::fs::canonicalize(&self.data_dir)
                .unwrap_or_else(|_| self.data_dir.clone())
                .to_string_lossy()
                .as_bytes(),
        );
        format!("profile:{}", hex_prefix(&digest.finalize()))
    }

    fn keyring_entry(&self) -> Result<keyring::Entry, String> {
        keyring::Entry::new(KEYRING_SERVICE, &self.credential_user())
            .map_err(|error| format!("无法打开系统凭据库：{error}"))
    }

    fn store_keychain(&self, key: &[u8; 32]) -> Result<(), String> {
        self.keyring_entry()?
            .set_secret(key)
            .map_err(|error| format!("无法将密钥保存在系统凭据库：{error}"))
    }

    fn load_keychain(&self) -> Result<[u8; 32], String> {
        let stored = self
            .keyring_entry()?
            .get_secret()
            .map_err(|error| format!("系统凭据库中找不到 MailMuse 密钥：{error}"))?;
        stored
            .as_slice()
            .try_into()
            .map_err(|_| "系统凭据库中的密钥长度无效".into())
    }

    fn delete_keychain(&self) -> Result<(), String> {
        match self.keyring_entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(error) => Err(format!("无法从系统凭据库删除旧密钥：{error}")),
        }
    }

    fn unlock_convenient(&self) -> Result<(), String> {
        let key = self.load_keychain()?;
        install_key(key);
        self.mark_unlocked();
        Ok(())
    }
}

fn validate_password(password: &str) -> Result<(), String> {
    if password.chars().count() < 12 {
        return Err("主密码至少需要 12 个字符".into());
    }
    if password.len() > 1024 {
        return Err("主密码过长".into());
    }
    Ok(())
}

fn derive_key(
    password: &str,
    salt: &[u8],
    memory_kib: u32,
    iterations: u32,
    lanes: u32,
    output: &mut [u8; 32],
) -> Result<(), String> {
    if !(8_192..=524_288).contains(&memory_kib)
        || !(1..=10).contains(&iterations)
        || !(1..=16).contains(&lanes)
        || memory_kib < lanes.saturating_mul(8)
    {
        return Err("保险库中的 Argon2 参数超出允许范围".into());
    }
    let params = Params::new(memory_kib, iterations, lanes, Some(output.len()))
        .map_err(|error| error.to_string())?;
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, output)
        .map_err(|error| error.to_string())
}

fn unwrap_password_key(metadata: &VaultMetadata, password: &str) -> Result<[u8; 32], String> {
    validate_password(password)?;
    let salt = decode_meta_field(metadata.salt.as_deref(), "salt")?;
    let nonce = decode_meta_field(metadata.wrap_nonce.as_deref(), "wrap nonce")?;
    let wrapped = decode_meta_field(metadata.wrapped_key.as_deref(), "wrapped key")?;
    if salt.len() != SALT_BYTES || nonce.len() != NONCE_BYTES {
        return Err("保险库配置中的密钥参数无效".into());
    }
    let memory_kib = metadata.argon_memory_kib.unwrap_or(ARGON_MEMORY_KIB);
    let iterations = metadata.argon_iterations.unwrap_or(ARGON_ITERATIONS);
    let lanes = metadata.argon_lanes.unwrap_or(ARGON_LANES);
    let mut wrapping_key = Zeroizing::new([0u8; 32]);
    derive_key(
        password,
        &salt,
        memory_kib,
        iterations,
        lanes,
        &mut wrapping_key,
    )?;
    let cipher = XChaCha20Poly1305::new_from_slice(wrapping_key.as_ref())
        .map_err(|_| "主密码密钥无效".to_string())?;
    let unwrapped = cipher
        .decrypt(
            XNonce::from_slice(&nonce),
            Payload {
                msg: &wrapped,
                aad: &key_wrap_aad(metadata),
            },
        )
        .map_err(|_| "主密码错误或保险库配置损坏".to_string())?;
    unwrapped
        .as_slice()
        .try_into()
        .map_err(|_| "保险库数据密钥长度无效".into())
}

fn key_wrap_aad(metadata: &VaultMetadata) -> Vec<u8> {
    format!(
        "MailMuse vault data key v1:{}:{}:{}:{}:{}:{}",
        metadata.format_version,
        metadata.level.as_str(),
        metadata.argon_memory_kib.unwrap_or_default(),
        metadata.argon_iterations.unwrap_or_default(),
        metadata.argon_lanes.unwrap_or_default(),
        metadata.salt.as_deref().unwrap_or_default(),
    )
    .into_bytes()
}

fn decode_meta_field(value: Option<&str>, label: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD
        .decode(value.ok_or_else(|| format!("保险库缺少 {label}"))?)
        .map_err(|_| format!("保险库 {label} 格式无效"))
}

fn hex_prefix(digest: &[u8]) -> String {
    digest
        .iter()
        .take(16)
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encrypted_payload_authenticates_data_and_context() {
        let key = [0x5a; 32];
        let original = b"private message body";
        let sealed = encrypt_with_key(&key, original, b"record:message-1").unwrap();
        assert!(sealed.starts_with(CIPHER_MAGIC));
        assert_ne!(sealed, original);
        assert_eq!(
            decrypt_with_key(&key, &sealed, b"record:message-1").unwrap(),
            original
        );
        assert!(decrypt_with_key(&key, &sealed, b"record:message-2").is_err());
        let mut damaged = sealed;
        *damaged.last_mut().unwrap() ^= 1;
        assert!(decrypt_with_key(&key, &damaged, b"record:message-1").is_err());
    }

    #[test]
    fn portable_master_password_wraps_a_random_data_key() {
        let dir = std::env::temp_dir().join(format!(
            "mailmuse-vault-test-{}-{}",
            std::process::id(),
            crate::util::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = VaultController {
            data_dir: dir.clone(),
            metadata: Mutex::new(None),
            status: Mutex::new(VaultStatus::SetupRequired),
            last_activity: Mutex::new(Instant::now()),
        };
        let data_key = [0x37; 32];
        let metadata = vault
            .wrap_key(
                SecurityLevel::Portable,
                &data_key,
                Some("correct horse battery staple"),
            )
            .unwrap();
        assert_eq!(metadata.level, SecurityLevel::Portable);
        assert_eq!(
            unwrap_password_key(&metadata, "correct horse battery staple").unwrap(),
            data_key
        );
        assert!(unwrap_password_key(&metadata, "wrong password value").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn rejects_unbounded_argon_parameters_from_metadata() {
        let mut key = [0; 32];
        assert!(derive_key("password", &[1; SALT_BYTES], u32::MAX, 3, 4, &mut key).is_err());
    }

    #[test]
    fn metadata_update_replaces_existing_file_without_truncating_on_failure() {
        let dir = std::env::temp_dir().join(format!(
            "mailmuse-vault-write-test-{}-{}",
            std::process::id(),
            crate::util::now_ms()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let vault = VaultController {
            data_dir: dir.clone(),
            metadata: Mutex::new(None),
            status: Mutex::new(VaultStatus::SetupRequired),
            last_activity: Mutex::new(Instant::now()),
        };
        let first = vault
            .wrap_key(
                SecurityLevel::Portable,
                &[0x37; 32],
                Some("correct horse battery staple"),
            )
            .unwrap();
        let second = vault
            .wrap_key(
                SecurityLevel::Strict,
                &[0x37; 32],
                Some("another correct horse battery"),
            )
            .unwrap();
        vault.write_metadata(&first).unwrap();
        vault.write_metadata(&second).unwrap();
        let saved: VaultMetadata =
            serde_json::from_slice(&std::fs::read(dir.join(META_FILE)).unwrap()).unwrap();
        assert_eq!(saved.level, SecurityLevel::Strict);
        assert_eq!(
            unwrap_password_key(&saved, "another correct horse battery").unwrap(),
            [0x37; 32]
        );
        std::fs::remove_dir_all(dir).unwrap();
    }
}
