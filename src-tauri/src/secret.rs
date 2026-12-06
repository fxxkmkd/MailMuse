//! Serde adapter for secrets persisted in local data files.
//!
//! Windows builds protect values with the current user's DPAPI profile. Older
//! plaintext values remain readable and are encrypted the next time they save.

use serde::{Deserialize, Deserializer, Serializer};
use serde_json::Value;

const PREFIX: &str = "dpapi:v1:";

pub fn has_plaintext_secrets(value: &Value) -> bool {
    #[cfg(windows)]
    {
        fn visit(value: &Value) -> bool {
            match value {
                Value::Object(fields) => fields.iter().any(|(key, value)| {
                    let is_secret = matches!(
                        key.as_str(),
                        "password"
                            | "accessToken"
                            | "refreshToken"
                            | "apiKey"
                            | "googleClientSecret"
                            | "microsoftClientSecret"
                            | "google"
                            | "microsoft"
                            | "deepl"
                            | "proxy"
                    );
                    (is_secret
                        && value.as_str().is_some_and(|stored| {
                            !stored.is_empty() && !stored.starts_with(PREFIX)
                        }))
                        || visit(value)
                }),
                Value::Array(values) => values.iter().any(visit),
                _ => false,
            }
        }
        visit(value)
    }
    #[cfg(not(windows))]
    {
        let _ = value;
        false
    }
}

pub fn serialize<S>(value: &str, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    if value.is_empty() {
        return serializer.serialize_str(value);
    }
    // New vault files protect the complete JSON record; keep the nested value
    // portable so moving an unlocked vault between operating systems does not
    // leave DPAPI-only ciphertext inside it.
    if crate::vault::has_key() {
        return serializer.serialize_str(value);
    }
    let protected = protect(value).map_err(serde::ser::Error::custom)?;
    serializer.serialize_str(&protected)
}

pub fn deserialize<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: Deserializer<'de>,
{
    let stored = String::deserialize(deserializer)?;
    if let Some(ciphertext) = stored.strip_prefix(PREFIX) {
        return unprotect(ciphertext).map_err(serde::de::Error::custom);
    }
    Ok(stored)
}

pub mod option {
    use super::*;

    pub fn serialize<S>(value: &Option<String>, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        match value {
            Some(value) => super::serialize(value, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
    where
        D: Deserializer<'de>,
    {
        Option::<String>::deserialize(deserializer)?
            .map(|stored| {
                if let Some(ciphertext) = stored.strip_prefix(PREFIX) {
                    unprotect(ciphertext).map_err(serde::de::Error::custom)
                } else {
                    Ok(stored)
                }
            })
            .transpose()
    }
}

#[cfg(windows)]
fn protect(value: &str) -> Result<String, String> {
    let bytes = protect_bytes(value.as_bytes())?;
    let encoded = base64::Engine::encode(&base64::engine::general_purpose::STANDARD, bytes);
    Ok(format!("{PREFIX}{encoded}"))
}

#[cfg(not(windows))]
fn protect(value: &str) -> Result<String, String> {
    Ok(value.to_string())
}

#[cfg(windows)]
pub fn protect_bytes(value: &[u8]) -> Result<Vec<u8>, String> {
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptProtectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(value.len()).map_err(|_| "data is too large")?,
        pbData: value.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptProtectData(
            &input,
            std::ptr::null(),
            null_mut(),
            null_mut(),
            null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err("Windows could not protect local mail data".into());
    }
    let bytes = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) };
    let encrypted = bytes.to_vec();
    unsafe { LocalFree(output.pbData.cast()) };
    Ok(encrypted)
}

#[cfg(not(windows))]
pub fn protect_bytes(value: &[u8]) -> Result<Vec<u8>, String> {
    Ok(value.to_vec())
}

#[cfg(windows)]
fn unprotect(ciphertext: &str) -> Result<String, String> {
    let encrypted = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, ciphertext)
        .map_err(|_| "stored secret is malformed")?;
    String::from_utf8(unprotect_bytes(&encrypted)?)
        .map_err(|_| "stored secret is not UTF-8".to_string())
}

#[cfg(windows)]
pub fn unprotect_bytes(ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
    };

    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(ciphertext.len()).map_err(|_| "stored data is too large")?,
        pbData: ciphertext.as_ptr() as *mut u8,
    };
    let mut output = CRYPT_INTEGER_BLOB::default();
    let ok = unsafe {
        CryptUnprotectData(
            &input,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
            CRYPTPROTECT_UI_FORBIDDEN,
            &mut output,
        )
    };
    if ok == 0 {
        return Err("Windows could not unprotect local mail data".into());
    }
    let bytes = unsafe { std::slice::from_raw_parts(output.pbData, output.cbData as usize) };
    let decoded = bytes.to_vec();
    unsafe { LocalFree(output.pbData.cast()) };
    Ok(decoded)
}

#[cfg(not(windows))]
pub fn unprotect_bytes(ciphertext: &[u8]) -> Result<Vec<u8>, String> {
    let _ = ciphertext;
    Err("DPAPI-protected local data can only be read on Windows".into())
}

#[cfg(not(windows))]
fn unprotect(_ciphertext: &str) -> Result<String, String> {
    Err("DPAPI-protected secrets can only be read on Windows".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_plaintext_values_remain_readable() {
        let value: String = serde_json::from_str("\"legacy-secret\"").unwrap();
        assert_eq!(value, "legacy-secret");
    }

    #[cfg(windows)]
    #[test]
    fn protected_values_round_trip_without_exposing_plaintext() {
        let value = "mail-password".to_string();
        let encoded = serde_json::to_string(&SecretRef(&value)).unwrap();
        assert!(encoded.starts_with(&format!("\"{PREFIX}")));
        assert!(!encoded.contains(&value));
        let restored: SecretRefOwned = serde_json::from_str(&encoded).unwrap();
        assert_eq!(restored.0, value);
    }

    struct SecretRef<'a>(&'a String);

    impl serde::Serialize for SecretRef<'_> {
        fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
        where
            S: Serializer,
        {
            serialize(self.0, serializer)
        }
    }

    #[cfg(windows)]
    struct SecretRefOwned(String);

    #[cfg(windows)]
    impl<'de> serde::Deserialize<'de> for SecretRefOwned {
        fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
        where
            D: Deserializer<'de>,
        {
            deserialize(deserializer).map(Self)
        }
    }
}
