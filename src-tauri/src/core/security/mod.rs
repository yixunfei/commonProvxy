use crate::core::error::AppError;
use base64::Engine;
use keyring::Entry;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CredentialPayload {
    pub username: String,
    pub password: String,
}

#[derive(Debug, Clone)]
pub struct CredentialStoreResult {
    pub password_ref: String,
    pub cipher_text: Option<String>,
    pub cipher_algo: Option<String>,
}

#[derive(Clone)]
pub struct CredentialStore {
    service_name: String,
}

impl CredentialStore {
    pub fn new(service_name: impl Into<String>) -> Self {
        Self {
            service_name: service_name.into(),
        }
    }

    pub fn store(
        &self,
        node_id: &str,
        username: &str,
        password: &str,
    ) -> Result<CredentialStoreResult, AppError> {
        let payload = CredentialPayload {
            username: username.to_string(),
            password: password.to_string(),
        };
        let serialized = serde_json::to_string(&payload)
            .map_err(|e| AppError::RuntimeFatal(format!("serialize credential failed: {e}")))?;

        let entry = Entry::new(&self.service_name, node_id)
            .map_err(|e| AppError::RuntimeFatal(format!("create keyring entry failed: {e}")))?;
        match entry.set_password(&serialized) {
            Ok(_) => Ok(CredentialStoreResult {
                password_ref: format!("keyring:{node_id}"),
                cipher_text: None,
                cipher_algo: None,
            }),
            Err(_) => {
                let encrypted = encrypt_fallback(&serialized)?;
                Ok(CredentialStoreResult {
                    password_ref: format!("db:{node_id}"),
                    cipher_text: Some(encrypted),
                    cipher_algo: Some("xor-sha256-base64".to_string()),
                })
            }
        }
    }

    pub fn load(
        &self,
        password_ref: &str,
        db_cipher: Option<(String, String)>,
    ) -> Result<Option<CredentialPayload>, AppError> {
        if let Some(node_id) = password_ref.strip_prefix("keyring:") {
            let entry = Entry::new(&self.service_name, node_id)
                .map_err(|e| AppError::RuntimeFatal(format!("create keyring entry failed: {e}")))?;
            if let Ok(value) = entry.get_password() {
                let payload = serde_json::from_str::<CredentialPayload>(&value).ok();
                return Ok(payload);
            }
            return Ok(None);
        }
        if password_ref.starts_with("db:") {
            if let Some((cipher, _algo)) = db_cipher {
                let plain = decrypt_fallback(&cipher)?;
                let payload = serde_json::from_str::<CredentialPayload>(&plain).ok();
                return Ok(payload);
            }
        }
        Ok(None)
    }
}

fn fallback_key() -> Vec<u8> {
    let mut hasher = Sha256::new();
    let user = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| "unknown".to_string());
    let host = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "localhost".to_string());
    hasher.update(format!("commonproxy:{user}:{host}"));
    hasher.finalize().to_vec()
}

fn encrypt_fallback(input: &str) -> Result<String, AppError> {
    let key = fallback_key();
    let bytes = input.as_bytes();
    let encrypted: Vec<u8> = bytes
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ key[i % key.len()])
        .collect();
    Ok(base64::engine::general_purpose::STANDARD.encode(encrypted))
}

fn decrypt_fallback(input: &str) -> Result<String, AppError> {
    let key = fallback_key();
    let cipher = base64::engine::general_purpose::STANDARD
        .decode(input)
        .map_err(|e| AppError::RuntimeFatal(format!("decode credential failed: {e}")))?;
    let plain: Vec<u8> = cipher
        .iter()
        .enumerate()
        .map(|(i, b)| b ^ key[i % key.len()])
        .collect();
    String::from_utf8(plain).map_err(|e| AppError::RuntimeFatal(format!("decode utf8 failed: {e}")))
}
