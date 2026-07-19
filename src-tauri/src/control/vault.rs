use super::db::{ControlDb, CredentialRevision, DbResult};
use crate::{docker, storage};
use base64::{engine::general_purpose::STANDARD, Engine};
use chacha20poly1305::{
    aead::{Aead, KeyInit, Payload},
    XChaCha20Poly1305, XNonce,
};
use rand::{rngs::OsRng, RngCore};
use std::path::Path;
use uuid::Uuid;
use zeroize::Zeroize;

#[derive(Clone)]
pub struct SecretVault {
    db: ControlDb,
    key: [u8; 32],
}

impl SecretVault {
    pub fn from_base64(db: ControlDb, encoded: &str) -> DbResult<Self> {
        let decoded = STANDARD
            .decode(encoded.trim())
            .map_err(|_| "WINDOCKER_MASTER_KEY must be base64-encoded".to_string())?;
        let key: [u8; 32] = decoded.try_into().map_err(|_| {
            "WINDOCKER_MASTER_KEY must decode to exactly 32 random bytes".to_string()
        })?;
        Ok(Self { db, key })
    }

    pub fn import_instance_if_needed(
        &self,
        instances_root: &Path,
        instance_id: &str,
    ) -> DbResult<String> {
        if let Some(credential) = self.db.active_credential(instance_id)? {
            return Ok(credential.id);
        }
        let path = storage::instance_path(instances_root, instance_id)
            .map_err(|error| error.to_string())?;
        let config = storage::read_instance(&path).map_err(|error| error.to_string())?;
        let mut credentials = docker::read_credentials(&path).map_err(|error| error.to_string())?;
        let revision = self.create_revision(
            instance_id,
            &config.username,
            &credentials.windows_password,
            true,
        )?;
        credentials.windows_password.zeroize();
        Ok(revision)
    }

    pub fn create_revision(
        &self,
        instance_id: &str,
        username: &str,
        password: &str,
        active: bool,
    ) -> DbResult<String> {
        let id = Uuid::new_v4().to_string();
        let mut nonce = [0_u8; 24];
        OsRng.fill_bytes(&mut nonce);
        let cipher = XChaCha20Poly1305::new((&self.key).into());
        let aad = aad(instance_id, &id, username);
        let ciphertext = cipher
            .encrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: password.as_bytes(),
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| "could not encrypt Windows credential".to_string())?;
        self.db.insert_credential(&CredentialRevision {
            id: id.clone(),
            instance_id: instance_id.to_string(),
            username: username.to_string(),
            nonce: nonce.to_vec(),
            ciphertext,
            active,
        })?;
        Ok(id)
    }

    pub fn decrypt_revision(&self, revision_id: &str) -> DbResult<(String, String, String)> {
        let revision = self
            .db
            .credential(revision_id)?
            .ok_or_else(|| "credential revision not found".to_string())?;
        let nonce: [u8; 24] = revision
            .nonce
            .as_slice()
            .try_into()
            .map_err(|_| "credential nonce is invalid".to_string())?;
        let cipher = XChaCha20Poly1305::new((&self.key).into());
        let aad = aad(&revision.instance_id, &revision.id, &revision.username);
        let mut plaintext = cipher
            .decrypt(
                XNonce::from_slice(&nonce),
                Payload {
                    msg: &revision.ciphertext,
                    aad: aad.as_bytes(),
                },
            )
            .map_err(|_| {
                "credential could not be decrypted; verify the server master key".to_string()
            })?;
        let password = String::from_utf8(plaintext.clone())
            .map_err(|_| "credential plaintext is not valid UTF-8".to_string())?;
        plaintext.zeroize();
        Ok((revision.instance_id, revision.username, password))
    }

    pub fn activate_and_materialize(
        &self,
        instances_root: &Path,
        instance_id: &str,
        revision_id: &str,
    ) -> DbResult<()> {
        let (credential_instance, username, mut password) = self.decrypt_revision(revision_id)?;
        if credential_instance != instance_id {
            password.zeroize();
            return Err("credential revision does not belong to this instance".into());
        }
        let path = storage::instance_path(instances_root, instance_id)
            .map_err(|error| error.to_string())?;
        let mut config = storage::read_instance(&path).map_err(|error| error.to_string())?;
        let mut credentials = docker::read_credentials(&path).map_err(|error| error.to_string())?;
        config.username = username;
        credentials.windows_password = password.clone();
        docker::write_runtime_files(&path, &config, &credentials)
            .map_err(|error| error.to_string())?;
        docker::write_dispatcher_runtime_files(&path, &config)
            .map_err(|error| error.to_string())?;
        storage::write_instance(&path, &config).map_err(|error| error.to_string())?;
        self.db.activate_credential(instance_id, revision_id)?;
        password.zeroize();
        credentials.windows_password.zeroize();
        Ok(())
    }
}

fn aad(instance_id: &str, revision_id: &str, username: &str) -> String {
    format!("windocker-credential-v1\0{instance_id}\0{revision_id}\0{username}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ciphertext_is_bound_to_revision_metadata() {
        let directory = tempfile::tempdir().unwrap();
        let db = ControlDb::open(directory.path()).unwrap();
        let vault = SecretVault { db, key: [7; 32] };
        let id = vault
            .create_revision("vm-1", "tester", "secret-password", true)
            .unwrap();
        let (instance, username, password) = vault.decrypt_revision(&id).unwrap();
        assert_eq!(
            (instance.as_str(), username.as_str(), password.as_str()),
            ("vm-1", "tester", "secret-password")
        );
    }
}
