use super::db::{AccessGrant, ControlDb, DbResult, Principal, PrincipalRole};
use argon2::{
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
    Argon2,
};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use chrono::Utc;
use rand::{rngs::OsRng, RngCore};
use sha2::{Digest, Sha256};
use uuid::Uuid;

pub const SESSION_COOKIE: &str = "windocker_session";

#[derive(Debug, Clone)]
pub struct RawSession {
    pub token: String,
    pub csrf: String,
    pub principal: Principal,
}

#[derive(Clone)]
pub struct AuthService {
    db: ControlDb,
    secure_cookie: bool,
}

impl AuthService {
    pub fn new(db: ControlDb, secure_cookie: bool) -> Self {
        Self { db, secure_cookie }
    }

    pub fn secure_cookie(&self) -> bool {
        self.secure_cookie
    }

    pub fn bootstrap_admin(&self, username: &str, password: &str) -> DbResult<bool> {
        if self.db.has_admin()? {
            return Ok(false);
        }
        validate_username(username)?;
        validate_password(password)?;
        self.db.insert_admin(
            &Uuid::new_v4().to_string(),
            username,
            &hash_password(password)?,
        )?;
        Ok(true)
    }

    pub fn login_admin(&self, username: &str, password: &str) -> DbResult<RawSession> {
        let Some((id, hash)) = self.db.admin_hash(username)? else {
            verify_dummy(password);
            return Err("invalid username or password".into());
        };
        if !verify_password(password, &hash) {
            return Err("invalid username or password".into());
        }
        self.db.touch_admin_login(&id)?;
        self.create_session(PrincipalRole::Admin, &id, None, 12 * 60 * 60)
    }

    pub fn login_fellow(
        &self,
        public_id: &str,
        username: &str,
        password: &str,
    ) -> DbResult<RawSession> {
        let Some(record) = self.db.access_grant_by_public_id(public_id)? else {
            verify_dummy(password);
            return Err("invalid workspace credentials".into());
        };
        let now = Utc::now().timestamp();
        if !record.grant.enabled
            || record.grant.username != username
            || record
                .grant
                .expires_at
                .is_some_and(|expires| expires <= now)
            || !verify_password(password, &record.password_hash)
        {
            return Err("invalid workspace credentials".into());
        }
        let lifetime = record
            .grant
            .expires_at
            .map(|expires| (expires - now).clamp(60, 12 * 60 * 60))
            .unwrap_or(12 * 60 * 60);
        self.create_session(
            PrincipalRole::Fellow,
            &record.grant.instance_id,
            Some(record.grant.instance_id.clone()),
            lifetime,
        )
    }

    pub fn authenticate(&self, raw_token: &str) -> DbResult<Option<Principal>> {
        self.db.session_by_token_hash(&sha256_text(raw_token))
    }

    pub fn logout(&self, session_id: &str) -> DbResult<()> {
        self.db.delete_session(session_id)
    }

    pub fn verify_csrf(principal: &Principal, token: &str) -> bool {
        !token.is_empty() && sha256_text(token) == principal.csrf_hash
    }

    fn create_session(
        &self,
        role: PrincipalRole,
        principal_id: &str,
        instance_id: Option<String>,
        lifetime_seconds: i64,
    ) -> DbResult<RawSession> {
        let token = random_url_token(32);
        let csrf = random_url_token(24);
        let principal = Principal {
            session_id: Uuid::new_v4().to_string(),
            principal_id: principal_id.to_string(),
            role,
            instance_id,
            csrf_hash: sha256_text(&csrf),
            expires_at: Utc::now().timestamp() + lifetime_seconds,
        };
        self.db.insert_session(&principal, &sha256_text(&token))?;
        Ok(RawSession {
            token,
            csrf,
            principal,
        })
    }
}

pub fn new_access_grant(
    instance_id: &str,
    credential_revision: &str,
    username: Option<String>,
    expires_at: Option<i64>,
) -> DbResult<(AccessGrant, String, String)> {
    if expires_at.is_some_and(|value| value <= Utc::now().timestamp()) {
        return Err("access expiration must be in the future".into());
    }
    let username = username.unwrap_or_else(|| "fellow".into());
    validate_username(&username)?;
    let password = generated_password();
    let now = Utc::now().to_rfc3339();
    let grant = AccessGrant {
        id: Uuid::new_v4().to_string(),
        instance_id: instance_id.to_string(),
        public_id: random_url_token(12),
        username,
        enabled: true,
        expires_at,
        credential_revision: credential_revision.to_string(),
        created_at: now.clone(),
        updated_at: now,
    };
    let hash = hash_password(&password)?;
    Ok((grant, password, hash))
}

pub fn hash_password(password: &str) -> DbResult<String> {
    validate_password(password)?;
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|error| format!("could not hash password: {error}"))
}

fn verify_password(password: &str, encoded: &str) -> bool {
    PasswordHash::new(encoded).ok().is_some_and(|hash| {
        Argon2::default()
            .verify_password(password.as_bytes(), &hash)
            .is_ok()
    })
}

fn verify_dummy(password: &str) {
    // A valid fixed hash keeps the unknown-user path close to the known-user path.
    let hash = "$argon2id$v=19$m=19456,t=2,p=1$c29tZXNhbHQxMjM0NTY3OA$4QbRZfJbO9n3H2USk8IhWpE8l0tK6O0kA+N5MuIFDXE";
    let _ = verify_password(password, hash);
}

pub fn validate_password(password: &str) -> DbResult<()> {
    if password.chars().count() < 12 || password.chars().count() > 256 {
        return Err("password must contain 12-256 characters".into());
    }
    if password
        .chars()
        .any(|character| matches!(character, '\n' | '\r' | '\0'))
    {
        return Err("password cannot contain line breaks or null bytes".into());
    }
    Ok(())
}

fn validate_username(username: &str) -> DbResult<()> {
    let valid = (3..=64).contains(&username.len())
        && username.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        });
    if valid {
        Ok(())
    } else {
        Err("username must be 3-64 letters, numbers, dots, dashes, or underscores".into())
    }
}

pub fn random_url_token(bytes: usize) -> String {
    let mut data = vec![0_u8; bytes];
    OsRng.fill_bytes(&mut data);
    URL_SAFE_NO_PAD.encode(data)
}

fn generated_password() -> String {
    format!(
        "{}-{}-{}-{}",
        random_url_token(6),
        random_url_token(6),
        random_url_token(6),
        random_url_token(6)
    )
}

pub fn sha256_text(value: &str) -> String {
    hex::encode(Sha256::digest(value.as_bytes()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashes_verify_without_storing_plaintext() {
        let hash = hash_password("a-good-test-password").unwrap();
        assert!(verify_password("a-good-test-password", &hash));
        assert!(!verify_password("a-different-password", &hash));
        assert!(!hash.contains("a-good-test-password"));
    }

    #[test]
    fn generated_grants_have_separate_random_secrets() {
        let (left, left_password, _) = new_access_grant("vm", "rev", None, None).unwrap();
        let (right, right_password, _) = new_access_grant("vm2", "rev2", None, None).unwrap();
        assert_ne!(left.public_id, right.public_id);
        assert_ne!(left_password, right_password);
    }

    #[test]
    fn fellow_identity_is_stable_for_the_assigned_vm() {
        let directory = tempfile::tempdir().unwrap();
        let db = ControlDb::open(directory.path()).unwrap();
        let (grant, password, hash) = new_access_grant("vm-1", "revision-1", None, None).unwrap();
        db.insert_access_grant(&grant, &hash).unwrap();
        let session = AuthService::new(db, false)
            .login_fellow(&grant.public_id, &grant.username, &password)
            .unwrap();
        assert_eq!(session.principal.principal_id, "vm-1");
        assert_eq!(session.principal.instance_id.as_deref(), Some("vm-1"));
    }
}
