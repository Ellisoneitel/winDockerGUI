use aes::Aes128;
use base64::{
    engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD},
    Engine,
};
#[cfg(test)]
use cbc::cipher::BlockDecryptMut;
use cbc::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use reqwest::Client;
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::collections::BTreeMap;

type Aes128CbcEnc = cbc::Encryptor<Aes128>;
#[cfg(test)]
type Aes128CbcDec = cbc::Decryptor<Aes128>;

#[derive(Clone)]
pub struct GuacamoleBroker {
    client: Client,
    internal_base: String,
    admin_public_base: String,
    fellow_public_base: String,
    local_public_base: String,
    secret: [u8; 16],
}

#[derive(Debug, Serialize)]
struct JsonLogin {
    username: String,
    expires: i64,
    connections: BTreeMap<String, JsonConnection>,
}

#[derive(Debug, Serialize)]
struct JsonConnection {
    protocol: String,
    parameters: BTreeMap<String, String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct TokenResponse {
    auth_token: String,
    #[serde(default = "default_data_source")]
    data_source: String,
}

fn default_data_source() -> String {
    "json".into()
}

fn rdp_parameters(
    relay_hostname: &str,
    username: &str,
    password: &str,
    clipboard_enabled: bool,
) -> BTreeMap<String, String> {
    let mut parameters = BTreeMap::new();
    parameters.insert("hostname".into(), relay_hostname.into());
    parameters.insert("port".into(), "3389".into());
    parameters.insert("username".into(), username.into());
    parameters.insert("password".into(), password.into());
    // The unattended Windows image enables TLS-encrypted RDP but explicitly
    // disables the NLA requirement. Forcing NLA causes FreeRDP to abort during
    // CredSSP negotiation even though the same account authenticates over TLS.
    parameters.insert("security".into(), "tls".into());
    parameters.insert("ignore-cert".into(), "true".into());
    parameters.insert("resize-method".into(), "display-update".into());
    parameters.insert("enable-wallpaper".into(), "false".into());
    parameters.insert("enable-font-smoothing".into(), "true".into());
    parameters.insert("enable-drive".into(), "false".into());
    parameters.insert("disable-upload".into(), "true".into());
    parameters.insert("disable-download".into(), "true".into());
    parameters.insert("disable-copy".into(), (!clipboard_enabled).to_string());
    parameters.insert("disable-paste".into(), (!clipboard_enabled).to_string());
    parameters.insert("enable-audio".into(), "true".into());
    parameters
}

impl GuacamoleBroker {
    pub fn new(
        internal_base: String,
        admin_public_base: String,
        fellow_public_base: String,
        local_public_base: String,
        secret_hex: &str,
    ) -> Result<Self, String> {
        let decoded = hex::decode(secret_hex.trim())
            .map_err(|_| "GUACAMOLE_JSON_SECRET must be 32 hexadecimal characters".to_string())?;
        let secret: [u8; 16] = decoded
            .try_into()
            .map_err(|_| "GUACAMOLE_JSON_SECRET must be exactly 128 bits".to_string())?;
        Ok(Self {
            client: Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()
                .map_err(|error| error.to_string())?,
            internal_base: internal_base.trim_end_matches('/').to_string(),
            admin_public_base: admin_public_base.trim_end_matches('/').to_string(),
            fellow_public_base: fellow_public_base.trim_end_matches('/').to_string(),
            local_public_base: local_public_base.trim_end_matches('/').to_string(),
            secret,
        })
    }

    pub async fn rdp_url(
        &self,
        session_name: &str,
        relay_hostname: &str,
        username: &str,
        password: &str,
        fellow_surface: bool,
        local_surface: bool,
        clipboard_enabled: bool,
    ) -> Result<String, String> {
        let parameters = rdp_parameters(relay_hostname, username, password, clipboard_enabled);
        let public_base = if local_surface {
            &self.local_public_base
        } else if fellow_surface {
            &self.fellow_public_base
        } else {
            &self.admin_public_base
        };
        self.exchange(session_name, "rdp", parameters, public_base)
            .await
    }

    pub async fn vnc_url(
        &self,
        session_name: &str,
        relay_hostname: &str,
        local_surface: bool,
    ) -> Result<String, String> {
        let mut parameters = BTreeMap::new();
        parameters.insert("hostname".into(), relay_hostname.into());
        parameters.insert("port".into(), "5900".into());
        parameters.insert("read-only".into(), "false".into());
        self.exchange(
            session_name,
            "vnc",
            parameters,
            if local_surface {
                &self.local_public_base
            } else {
                &self.admin_public_base
            },
        )
        .await
    }

    async fn exchange(
        &self,
        name: &str,
        protocol: &str,
        parameters: BTreeMap<String, String>,
        public_base: &str,
    ) -> Result<String, String> {
        let login = JsonLogin {
            username: name.to_string(),
            expires: chrono::Utc::now().timestamp_millis() + 60_000,
            connections: BTreeMap::from([(
                name.to_string(),
                JsonConnection {
                    protocol: protocol.into(),
                    parameters,
                },
            )]),
        };
        let plaintext = serde_json::to_vec(&login).map_err(|error| error.to_string())?;
        let data = encrypt_json(&self.secret, &plaintext)?;
        let response = self
            .client
            .post(format!("{}/api/tokens", self.internal_base))
            .form(&[("data", data)])
            .send()
            .await
            .map_err(|error| format!("desktop gateway is unavailable: {error}"))?;
        if !response.status().is_success() {
            return Err(format!(
                "desktop gateway rejected the session ({})",
                response.status()
            ));
        }
        let token: TokenResponse = response
            .json()
            .await
            .map_err(|error| format!("desktop gateway returned an invalid response: {error}"))?;
        let client_id = URL_SAFE_NO_PAD.encode(format!("{name}\0c\0{}", token.data_source));
        Ok(format!(
            "{}/#/client/{client_id}?token={}",
            public_base,
            urlencoding::encode(&token.auth_token)
        ))
    }
}

pub fn encrypt_json(key: &[u8; 16], plaintext: &[u8]) -> Result<String, String> {
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).map_err(|error| error.to_string())?;
    mac.update(plaintext);
    let signature = mac.finalize().into_bytes();
    let mut signed = Vec::with_capacity(signature.len() + plaintext.len());
    signed.extend_from_slice(&signature);
    signed.extend_from_slice(plaintext);
    let ciphertext = Aes128CbcEnc::new(key.into(), (&[0_u8; 16]).into())
        .encrypt_padded_vec_mut::<Pkcs7>(&signed);
    Ok(STANDARD.encode(ciphertext))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rdp_uses_encrypted_tls_and_preserves_transfer_controls() {
        let parameters = rdp_parameters("relay", "user", "secret", false);
        assert_eq!(parameters.get("security").map(String::as_str), Some("tls"));
        assert_eq!(
            parameters.get("ignore-cert").map(String::as_str),
            Some("true")
        );
        assert_eq!(
            parameters.get("disable-upload").map(String::as_str),
            Some("true")
        );
        assert_eq!(
            parameters.get("disable-download").map(String::as_str),
            Some("true")
        );
        assert_eq!(
            parameters.get("disable-copy").map(String::as_str),
            Some("true")
        );
        assert_eq!(
            parameters.get("disable-paste").map(String::as_str),
            Some("true")
        );
    }

    #[test]
    fn encrypted_json_round_trips_and_has_valid_hmac() {
        let key = [9_u8; 16];
        let payload = br#"{"username":"test","connections":{}}"#;
        let encoded = encrypt_json(&key, payload).unwrap();
        let encrypted = STANDARD.decode(encoded).unwrap();
        let decrypted = Aes128CbcDec::new((&key).into(), (&[0_u8; 16]).into())
            .decrypt_padded_vec_mut::<Pkcs7>(&encrypted)
            .unwrap();
        let (signature, plaintext) = decrypted.split_at(32);
        let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(&key).unwrap();
        mac.update(plaintext);
        mac.verify_slice(signature).unwrap();
        assert_eq!(plaintext, payload);
    }
}
