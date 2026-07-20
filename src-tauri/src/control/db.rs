use chrono::Utc;
use rusqlite::{params, Connection, OptionalExtension, Row, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

pub type DbResult<T> = Result<T, String>;

#[derive(Clone)]
pub struct ControlDb {
    path: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub enum PrincipalRole {
    Admin,
    Fellow,
}

impl PrincipalRole {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Admin => "admin",
            Self::Fellow => "fellow",
        }
    }

    fn parse(value: &str) -> DbResult<Self> {
        match value {
            "admin" => Ok(Self::Admin),
            "fellow" => Ok(Self::Fellow),
            _ => Err("database contains an invalid principal role".into()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Principal {
    pub session_id: String,
    pub principal_id: String,
    pub role: PrincipalRole,
    pub instance_id: Option<String>,
    pub csrf_hash: String,
    pub expires_at: i64,
    pub identity_email: Option<String>,
    pub identity_subject: Option<String>,
    pub admin_override: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AdminAccount {
    pub id: String,
    pub email: String,
    pub display_name: String,
    pub active: bool,
    pub must_change_password: bool,
    pub created_at: String,
    pub last_login_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstancePolicy {
    pub instance_id: String,
    pub fellow_snapshot_quota: u32,
    pub max_snapshot_bytes: Option<u64>,
    pub fellow_can_start: bool,
    pub fellow_can_stop: bool,
    pub fellow_can_restart: bool,
    pub fellow_can_snapshot: bool,
    pub clipboard_allowed: bool,
    pub clipboard_default: bool,
    pub auto_stop_minutes: Option<u32>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccessGrant {
    pub id: String,
    pub instance_id: String,
    pub public_id: String,
    pub username: String,
    pub assigned_email: String,
    pub enabled: bool,
    pub expires_at: Option<i64>,
    pub credential_revision: String,
    pub created_at: String,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceReadiness {
    pub instance_id: String,
    pub state: String,
    pub package_staged: bool,
    pub rdp_verified: bool,
    pub media_detached: bool,
    pub baseline_snapshot_id: Option<String>,
    pub finalized_at: Option<String>,
    pub assignment_override_reason: Option<String>,
    pub assignment_override_at: Option<String>,
    pub assignment_override_by: Option<String>,
    pub updated_at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PresenceRecord {
    pub session_id: String,
    pub instance_id: String,
    pub actor_kind: String,
    pub email: String,
    pub workspace_open: bool,
    pub desktop_connected: bool,
    pub connected_at: Option<String>,
    pub last_seen_at: String,
}

#[derive(Debug, Clone)]
pub struct AccessGrantWithHash {
    pub grant: AccessGrant,
    pub password_hash: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotRecord {
    pub snapshot_id: String,
    pub instance_id: String,
    pub owner_kind: String,
    pub owner_id: String,
    pub protected: bool,
    pub fellow_visible: bool,
    pub credential_revision: Option<String>,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobRecord {
    pub id: String,
    pub kind: String,
    pub instance_id: Option<String>,
    pub actor_kind: String,
    pub actor_id: String,
    pub status: String,
    pub phase: String,
    pub current: u64,
    pub total: u64,
    pub output_bytes: u64,
    pub bytes_per_second: u64,
    pub eta_seconds: Option<u64>,
    pub message: String,
    pub restart_after: bool,
    pub cancellable: bool,
    pub integrity_uncertain: bool,
    pub error: Option<String>,
    pub result: Option<serde_json::Value>,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditEvent {
    pub id: i64,
    pub created_at: String,
    pub actor_kind: String,
    pub actor_id: String,
    pub instance_id: Option<String>,
    pub action: String,
    pub outcome: String,
    pub detail: String,
    pub remote_address: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CredentialRevision {
    pub id: String,
    pub instance_id: String,
    pub username: String,
    pub nonce: Vec<u8>,
    pub ciphertext: Vec<u8>,
    pub active: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RestoreRecord {
    pub id: String,
    pub instance_id: String,
    pub rollback_id: String,
    pub actor_kind: String,
    pub actor_id: String,
    pub source_snapshot_id: String,
    pub previous_credential_revision: Option<String>,
    pub used: bool,
    pub created_at: String,
}

impl ControlDb {
    pub fn open(data_root: &Path) -> DbResult<Self> {
        fs::create_dir_all(data_root)
            .map_err(|error| format!("could not create control data directory: {error}"))?;
        let db = Self {
            path: data_root.join("control.sqlite3"),
        };
        db.migrate()?;
        db.reconcile_interrupted_jobs()?;
        Ok(db)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn connect(&self) -> DbResult<Connection> {
        let connection = Connection::open(&self.path)
            .map_err(|error| format!("could not open control database: {error}"))?;
        connection
            .busy_timeout(Duration::from_secs(10))
            .map_err(|error| error.to_string())?;
        connection
            .execute_batch(
                "PRAGMA foreign_keys=ON; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL;",
            )
            .map_err(|error| error.to_string())?;
        Ok(connection)
    }

    fn migrate(&self) -> DbResult<()> {
        let mut connection = self.connect()?;
        let transaction = connection
            .transaction()
            .map_err(|error| error.to_string())?;
        transaction.execute_batch(
            r#"
CREATE TABLE IF NOT EXISTS schema_migrations (
  version INTEGER PRIMARY KEY,
  applied_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS admins (
  id TEXT PRIMARY KEY,
  username TEXT NOT NULL COLLATE NOCASE UNIQUE,
  email TEXT NOT NULL COLLATE NOCASE UNIQUE,
  display_name TEXT NOT NULL,
  password_hash TEXT NOT NULL,
  active INTEGER NOT NULL DEFAULT 1,
  must_change_password INTEGER NOT NULL DEFAULT 1,
  created_at TEXT NOT NULL,
  last_login_at TEXT
);
CREATE TABLE IF NOT EXISTS sessions (
  id TEXT PRIMARY KEY,
  token_hash TEXT NOT NULL UNIQUE,
  csrf_hash TEXT NOT NULL,
  role TEXT NOT NULL CHECK(role IN ('admin','fellow')),
  principal_id TEXT NOT NULL,
  instance_id TEXT,
  expires_at INTEGER NOT NULL,
  created_at TEXT NOT NULL,
  last_seen_at TEXT NOT NULL
  ,identity_email TEXT
  ,identity_subject TEXT
  ,admin_override INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS sessions_token_idx ON sessions(token_hash);
CREATE TABLE IF NOT EXISTS instance_policies (
  instance_id TEXT PRIMARY KEY,
  fellow_snapshot_quota INTEGER NOT NULL DEFAULT 3 CHECK(fellow_snapshot_quota BETWEEN 0 AND 100),
  max_snapshot_bytes INTEGER,
  fellow_can_start INTEGER NOT NULL DEFAULT 1,
  fellow_can_stop INTEGER NOT NULL DEFAULT 1,
  fellow_can_restart INTEGER NOT NULL DEFAULT 1,
  fellow_can_snapshot INTEGER NOT NULL DEFAULT 1,
  clipboard_allowed INTEGER NOT NULL DEFAULT 1,
  clipboard_default INTEGER NOT NULL DEFAULT 0,
  auto_stop_minutes INTEGER,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS access_grants (
  id TEXT PRIMARY KEY,
  instance_id TEXT NOT NULL UNIQUE,
  public_id TEXT NOT NULL UNIQUE,
  username TEXT NOT NULL,
  assigned_email TEXT NOT NULL,
  password_hash TEXT NOT NULL,
  enabled INTEGER NOT NULL DEFAULT 1,
  expires_at INTEGER,
  credential_revision TEXT NOT NULL,
  created_at TEXT NOT NULL,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS snapshot_records (
  snapshot_id TEXT PRIMARY KEY,
  instance_id TEXT NOT NULL,
  owner_kind TEXT NOT NULL CHECK(owner_kind IN ('admin','fellow')),
  owner_id TEXT NOT NULL,
  protected INTEGER NOT NULL DEFAULT 0,
  fellow_visible INTEGER NOT NULL DEFAULT 0,
  credential_revision TEXT,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS snapshots_instance_idx ON snapshot_records(instance_id, created_at DESC);
CREATE TABLE IF NOT EXISTS jobs (
  id TEXT PRIMARY KEY,
  kind TEXT NOT NULL,
  instance_id TEXT,
  actor_kind TEXT NOT NULL,
  actor_id TEXT NOT NULL,
  status TEXT NOT NULL CHECK(status IN ('queued','running','succeeded','failed','cancelled','interrupted')),
  phase TEXT NOT NULL,
  current INTEGER NOT NULL DEFAULT 0,
  total INTEGER NOT NULL DEFAULT 0,
  output_bytes INTEGER NOT NULL DEFAULT 0,
  bytes_per_second INTEGER NOT NULL DEFAULT 0,
  eta_seconds INTEGER,
  message TEXT NOT NULL,
  restart_after INTEGER NOT NULL DEFAULT 0,
  cancellable INTEGER NOT NULL DEFAULT 0,
  integrity_uncertain INTEGER NOT NULL DEFAULT 0,
  error TEXT,
  result_json TEXT,
  created_at TEXT NOT NULL,
  started_at TEXT,
  finished_at TEXT
);
CREATE INDEX IF NOT EXISTS jobs_instance_idx ON jobs(instance_id, created_at DESC);
CREATE TABLE IF NOT EXISTS audit_events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  created_at TEXT NOT NULL,
  actor_kind TEXT NOT NULL,
  actor_id TEXT NOT NULL,
  instance_id TEXT,
  action TEXT NOT NULL,
  outcome TEXT NOT NULL,
  detail TEXT NOT NULL,
  remote_address TEXT
);
CREATE INDEX IF NOT EXISTS audit_created_idx ON audit_events(created_at DESC);
CREATE TABLE IF NOT EXISTS credential_revisions (
  id TEXT PRIMARY KEY,
  instance_id TEXT NOT NULL,
  username TEXT NOT NULL,
  nonce BLOB NOT NULL,
  ciphertext BLOB NOT NULL,
  active INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS one_active_credential_per_instance
  ON credential_revisions(instance_id) WHERE active=1;
CREATE TABLE IF NOT EXISTS restore_records (
  id TEXT PRIMARY KEY,
  instance_id TEXT NOT NULL,
  rollback_id TEXT NOT NULL UNIQUE,
  actor_kind TEXT NOT NULL,
  actor_id TEXT NOT NULL,
  source_snapshot_id TEXT NOT NULL,
  previous_credential_revision TEXT,
  used INTEGER NOT NULL DEFAULT 0,
  created_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS restore_instance_idx ON restore_records(instance_id, created_at DESC);
CREATE TABLE IF NOT EXISTS instance_readiness (
  instance_id TEXT PRIMARY KEY,
  state TEXT NOT NULL DEFAULT 'draft' CHECK(state IN ('draft','installing','preparing','ready','assigned','needs-attention')),
  package_staged INTEGER NOT NULL DEFAULT 0,
  rdp_verified INTEGER NOT NULL DEFAULT 0,
  media_detached INTEGER NOT NULL DEFAULT 0,
  baseline_snapshot_id TEXT,
  finalized_at TEXT,
  assignment_override_reason TEXT,
  assignment_override_at TEXT,
  assignment_override_by TEXT,
  updated_at TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS presence (
  session_id TEXT PRIMARY KEY,
  instance_id TEXT NOT NULL,
  actor_kind TEXT NOT NULL CHECK(actor_kind IN ('fellow','admin')),
  email TEXT NOT NULL,
  workspace_open INTEGER NOT NULL DEFAULT 1,
  desktop_connected INTEGER NOT NULL DEFAULT 0,
  connected_at TEXT,
  last_seen_at TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS presence_instance_idx ON presence(instance_id,last_seen_at DESC);
"#,
        ).map_err(|error| format!("could not migrate control database: {error}"))?;
        for (table, column, definition) in [
            ("admins", "email", "TEXT"),
            ("admins", "display_name", "TEXT"),
            (
                "admins",
                "must_change_password",
                "INTEGER NOT NULL DEFAULT 1",
            ),
            ("sessions", "identity_email", "TEXT"),
            ("sessions", "identity_subject", "TEXT"),
            ("sessions", "admin_override", "INTEGER NOT NULL DEFAULT 0"),
            (
                "instance_policies",
                "clipboard_allowed",
                "INTEGER NOT NULL DEFAULT 1",
            ),
            (
                "instance_policies",
                "clipboard_default",
                "INTEGER NOT NULL DEFAULT 0",
            ),
            ("access_grants", "assigned_email", "TEXT"),
        ] {
            let exists: bool = transaction
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM pragma_table_info(?1) WHERE name=?2)",
                    params![table, column],
                    |row| row.get(0),
                )
                .map_err(|error| error.to_string())?;
            if !exists {
                transaction
                    .execute_batch(&format!(
                        "ALTER TABLE {table} ADD COLUMN {column} {definition};"
                    ))
                    .map_err(|error| format!("could not add {table}.{column}: {error}"))?;
            }
        }
        transaction
            .execute(
                "UPDATE admins SET email=COALESCE(NULLIF(email,''),username),display_name=COALESCE(NULLIF(display_name,''),username)",
                [],
            )
            .map_err(|error| error.to_string())?;
        transaction
            .execute(
                "UPDATE access_grants SET assigned_email=COALESCE(assigned_email,'')",
                [],
            )
            .map_err(|error| error.to_string())?;
        transaction
            .execute_batch("CREATE UNIQUE INDEX IF NOT EXISTS admins_email_idx ON admins(email COLLATE NOCASE);")
            .map_err(|error| error.to_string())?;
        transaction
            .execute(
                "INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES(1, ?1)",
                [Utc::now().to_rfc3339()],
            )
            .map_err(|error| error.to_string())?;
        transaction
            .execute(
                "INSERT OR IGNORE INTO schema_migrations(version, applied_at) VALUES(2, ?1)",
                [Utc::now().to_rfc3339()],
            )
            .map_err(|error| error.to_string())?;
        transaction.commit().map_err(|error| error.to_string())
    }

    pub fn has_admin(&self) -> DbResult<bool> {
        self.connect()?
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM admins WHERE active=1)",
                [],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())
    }

    pub fn insert_admin(
        &self,
        id: &str,
        email: &str,
        display_name: &str,
        password_hash: &str,
        must_change_password: bool,
    ) -> DbResult<()> {
        self.connect()?
            .execute(
                "INSERT INTO admins(id,username,email,display_name,password_hash,must_change_password,created_at) VALUES(?1,?2,?2,?3,?4,?5,?6)",
                params![id, email, display_name, password_hash, must_change_password, Utc::now().to_rfc3339()],
            )
            .map(|_| ())
            .map_err(|error| format!("could not create administrator: {error}"))
    }

    pub fn admin_hash(&self, email: &str) -> DbResult<Option<(String, String, bool)>> {
        self.connect()?
            .query_row(
                "SELECT id,password_hash,must_change_password FROM admins WHERE email=?1 COLLATE NOCASE AND active=1",
                [email],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()
            .map_err(|error| error.to_string())
    }

    pub fn admin_by_email(&self, email: &str) -> DbResult<Option<AdminAccount>> {
        self.connect()?
            .query_row(
                "SELECT id,email,display_name,active,must_change_password,created_at,last_login_at FROM admins WHERE email=?1 COLLATE NOCASE",
                [email],
                admin_from_row,
            )
            .optional()
            .map_err(|error| error.to_string())
    }

    pub fn admin_by_id(&self, id: &str) -> DbResult<Option<AdminAccount>> {
        self.connect()?
            .query_row(
                "SELECT id,email,display_name,active,must_change_password,created_at,last_login_at FROM admins WHERE id=?1",
                [id],
                admin_from_row,
            )
            .optional()
            .map_err(|error| error.to_string())
    }

    pub fn list_admins(&self) -> DbResult<Vec<AdminAccount>> {
        let connection = self.connect()?;
        let mut statement = connection
            .prepare("SELECT id,email,display_name,active,must_change_password,created_at,last_login_at FROM admins ORDER BY created_at")
            .map_err(|error| error.to_string())?;
        let accounts = statement
            .query_map([], admin_from_row)
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        Ok(accounts)
    }

    pub fn active_admin_count(&self) -> DbResult<u32> {
        self.connect()?
            .query_row("SELECT COUNT(*) FROM admins WHERE active=1", [], |row| {
                row.get(0)
            })
            .map_err(|error| error.to_string())
    }

    pub fn update_admin_password(
        &self,
        id: &str,
        password_hash: &str,
        must_change_password: bool,
        revoke_sessions: bool,
    ) -> DbResult<()> {
        let mut connection = self.connect()?;
        let transaction = connection
            .transaction()
            .map_err(|error| error.to_string())?;
        let changed = transaction
            .execute(
                "UPDATE admins SET password_hash=?2,must_change_password=?3 WHERE id=?1 AND active=1",
                params![id, password_hash, must_change_password],
            )
            .map_err(|error| error.to_string())?;
        if changed != 1 {
            return Err("administrator was not found or is inactive".into());
        }
        if revoke_sessions {
            transaction
                .execute(
                    "DELETE FROM presence WHERE session_id IN (SELECT id FROM sessions WHERE role='admin' AND principal_id=?1)",
                    [id],
                )
                .map_err(|error| error.to_string())?;
            transaction
                .execute(
                    "DELETE FROM sessions WHERE role='admin' AND principal_id=?1",
                    [id],
                )
                .map_err(|error| error.to_string())?;
        }
        transaction.commit().map_err(|error| error.to_string())
    }

    pub fn set_admin_active(&self, id: &str, active: bool) -> DbResult<()> {
        let mut connection = self.connect()?;
        let transaction = connection
            .transaction()
            .map_err(|error| error.to_string())?;
        if !active {
            let count: u32 = transaction
                .query_row("SELECT COUNT(*) FROM admins WHERE active=1", [], |row| {
                    row.get(0)
                })
                .map_err(|error| error.to_string())?;
            if count <= 1 {
                return Err("the last active administrator cannot be deactivated".into());
            }
        }
        let changed = transaction
            .execute(
                "UPDATE admins SET active=?2 WHERE id=?1",
                params![id, active],
            )
            .map_err(|error| error.to_string())?;
        if changed != 1 {
            return Err("administrator was not found".into());
        }
        if !active {
            transaction
                .execute(
                    "DELETE FROM presence WHERE session_id IN (SELECT id FROM sessions WHERE principal_id=?1)",
                    [id],
                )
                .map_err(|error| error.to_string())?;
            transaction
                .execute("DELETE FROM sessions WHERE principal_id=?1", [id])
                .map_err(|error| error.to_string())?;
        }
        transaction.commit().map_err(|error| error.to_string())
    }

    pub fn touch_admin_login(&self, id: &str) -> DbResult<()> {
        self.connect()?
            .execute(
                "UPDATE admins SET last_login_at=?2 WHERE id=?1",
                params![id, Utc::now().to_rfc3339()],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    pub fn insert_session(&self, principal: &Principal, token_hash: &str) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        self.connect()?.execute(
            "INSERT INTO sessions(id,token_hash,csrf_hash,role,principal_id,instance_id,expires_at,created_at,last_seen_at,identity_email,identity_subject,admin_override) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?8,?9,?10,?11)",
            params![principal.session_id, token_hash, principal.csrf_hash, principal.role.as_str(), principal.principal_id, principal.instance_id, principal.expires_at, now, principal.identity_email, principal.identity_subject, principal.admin_override],
        ).map(|_| ()).map_err(|error| error.to_string())
    }

    pub fn session_by_token_hash(&self, token_hash: &str) -> DbResult<Option<Principal>> {
        let now = Utc::now().timestamp();
        let principal = self.connect()?.query_row(
            "SELECT id,principal_id,role,instance_id,csrf_hash,expires_at,identity_email,identity_subject,admin_override FROM sessions WHERE token_hash=?1 AND expires_at>?2",
            params![token_hash, now],
            |row| {
                let role: String = row.get(2)?;
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, role, row.get::<_, Option<String>>(3)?, row.get::<_, String>(4)?, row.get::<_, i64>(5)?, row.get::<_, Option<String>>(6)?, row.get::<_, Option<String>>(7)?, row.get::<_, bool>(8)?))
            },
        ).optional().map_err(|error| error.to_string())?;
        principal
            .map(
                |(
                    session_id,
                    principal_id,
                    role,
                    instance_id,
                    csrf_hash,
                    expires_at,
                    identity_email,
                    identity_subject,
                    admin_override,
                )| {
                    Ok(Principal {
                        session_id,
                        principal_id,
                        role: PrincipalRole::parse(&role)?,
                        instance_id,
                        csrf_hash,
                        expires_at,
                        identity_email,
                        identity_subject,
                        admin_override,
                    })
                },
            )
            .transpose()
    }

    pub fn delete_session(&self, session_id: &str) -> DbResult<()> {
        let mut connection = self.connect()?;
        let transaction = connection
            .transaction()
            .map_err(|error| error.to_string())?;
        transaction
            .execute("DELETE FROM presence WHERE session_id=?1", [session_id])
            .map_err(|error| error.to_string())?;
        transaction
            .execute("DELETE FROM sessions WHERE id=?1", [session_id])
            .map_err(|error| error.to_string())?;
        transaction.commit().map_err(|error| error.to_string())
    }

    pub fn purge_sessions(&self) -> DbResult<()> {
        self.connect()?
            .execute(
                "DELETE FROM sessions WHERE expires_at<=?1",
                [Utc::now().timestamp()],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    pub fn ensure_policy(&self, instance_id: &str) -> DbResult<InstancePolicy> {
        let now = Utc::now().to_rfc3339();
        let connection = self.connect()?;
        connection
            .execute(
                "INSERT OR IGNORE INTO instance_policies(instance_id,updated_at) VALUES(?1,?2)",
                params![instance_id, now],
            )
            .map_err(|error| error.to_string())?;
        connection.query_row(
            "SELECT instance_id,fellow_snapshot_quota,max_snapshot_bytes,fellow_can_start,fellow_can_stop,fellow_can_restart,fellow_can_snapshot,clipboard_allowed,clipboard_default,auto_stop_minutes,updated_at FROM instance_policies WHERE instance_id=?1",
            [instance_id], policy_from_row,
        ).map_err(|error| error.to_string())
    }

    pub fn update_policy(&self, policy: &InstancePolicy) -> DbResult<InstancePolicy> {
        if policy.fellow_snapshot_quota > 100 {
            return Err("fellow snapshot quota must be between 0 and 100".into());
        }
        if policy
            .auto_stop_minutes
            .is_some_and(|minutes| !(1..=10_080).contains(&minutes))
        {
            return Err("automatic stop must be disabled or between 1 minute and 7 days".into());
        }
        let now = Utc::now().to_rfc3339();
        self.connect()?.execute(
            "INSERT INTO instance_policies(instance_id,fellow_snapshot_quota,max_snapshot_bytes,fellow_can_start,fellow_can_stop,fellow_can_restart,fellow_can_snapshot,clipboard_allowed,clipboard_default,auto_stop_minutes,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) ON CONFLICT(instance_id) DO UPDATE SET fellow_snapshot_quota=excluded.fellow_snapshot_quota,max_snapshot_bytes=excluded.max_snapshot_bytes,fellow_can_start=excluded.fellow_can_start,fellow_can_stop=excluded.fellow_can_stop,fellow_can_restart=excluded.fellow_can_restart,fellow_can_snapshot=excluded.fellow_can_snapshot,clipboard_allowed=excluded.clipboard_allowed,clipboard_default=excluded.clipboard_default,auto_stop_minutes=excluded.auto_stop_minutes,updated_at=excluded.updated_at",
            params![policy.instance_id, policy.fellow_snapshot_quota, policy.max_snapshot_bytes, policy.fellow_can_start, policy.fellow_can_stop, policy.fellow_can_restart, policy.fellow_can_snapshot, policy.clipboard_allowed, policy.clipboard_default, policy.auto_stop_minutes, now],
        ).map_err(|error| error.to_string())?;
        self.ensure_policy(&policy.instance_id)
    }

    pub fn insert_access_grant(&self, grant: &AccessGrant, password_hash: &str) -> DbResult<()> {
        self.connect()?.execute(
            "INSERT INTO access_grants(id,instance_id,public_id,username,assigned_email,password_hash,enabled,expires_at,credential_revision,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11) ON CONFLICT(instance_id) DO UPDATE SET id=excluded.id,public_id=excluded.public_id,username=excluded.username,assigned_email=excluded.assigned_email,password_hash=excluded.password_hash,enabled=excluded.enabled,expires_at=excluded.expires_at,credential_revision=excluded.credential_revision,updated_at=excluded.updated_at",
            params![grant.id,grant.instance_id,grant.public_id,grant.username,grant.assigned_email,password_hash,grant.enabled,grant.expires_at,grant.credential_revision,grant.created_at,grant.updated_at],
        ).map(|_| ()).map_err(|error| error.to_string())
    }

    pub fn access_grant_by_public_id(
        &self,
        public_id: &str,
    ) -> DbResult<Option<AccessGrantWithHash>> {
        self.connect()?.query_row(
            "SELECT id,instance_id,public_id,username,assigned_email,password_hash,enabled,expires_at,credential_revision,created_at,updated_at FROM access_grants WHERE public_id=?1",
            [public_id], access_grant_with_hash_from_row,
        ).optional().map_err(|error| error.to_string())
    }

    pub fn access_grant_for_instance(&self, instance_id: &str) -> DbResult<Option<AccessGrant>> {
        self.connect()?.query_row(
            "SELECT id,instance_id,public_id,username,assigned_email,enabled,expires_at,credential_revision,created_at,updated_at FROM access_grants WHERE instance_id=?1",
            [instance_id], access_grant_from_row,
        ).optional().map_err(|error| error.to_string())
    }

    pub fn revoke_access_grant(&self, instance_id: &str) -> DbResult<()> {
        let mut connection = self.connect()?;
        let transaction = connection
            .transaction()
            .map_err(|error| error.to_string())?;
        transaction
            .execute(
                "UPDATE access_grants SET enabled=0,updated_at=?2 WHERE instance_id=?1",
                params![instance_id, Utc::now().to_rfc3339()],
            )
            .map_err(|error| error.to_string())?;
        transaction
            .execute(
                "DELETE FROM presence WHERE session_id IN (SELECT id FROM sessions WHERE role='fellow' AND instance_id=?1)",
                [instance_id],
            )
            .map_err(|error| error.to_string())?;
        transaction
            .execute(
                "DELETE FROM sessions WHERE role='fellow' AND instance_id=?1",
                [instance_id],
            )
            .map_err(|error| error.to_string())?;
        transaction.commit().map_err(|error| error.to_string())
    }

    pub fn ensure_readiness(
        &self,
        instance_id: &str,
        package_staged: bool,
    ) -> DbResult<InstanceReadiness> {
        let now = Utc::now().to_rfc3339();
        let connection = self.connect()?;
        connection
            .execute(
                "INSERT OR IGNORE INTO instance_readiness(instance_id,state,package_staged,updated_at) VALUES(?1,'draft',?2,?3)",
                params![instance_id, package_staged, now],
            )
            .map_err(|error| error.to_string())?;
        connection
            .query_row(
                "SELECT instance_id,state,package_staged,rdp_verified,media_detached,baseline_snapshot_id,finalized_at,assignment_override_reason,assignment_override_at,assignment_override_by,updated_at FROM instance_readiness WHERE instance_id=?1",
                [instance_id],
                readiness_from_row,
            )
            .map_err(|error| error.to_string())
    }

    pub fn update_readiness(
        &self,
        instance_id: &str,
        state: &str,
        package_staged: bool,
        rdp_verified: bool,
        media_detached: bool,
        baseline_snapshot_id: Option<&str>,
    ) -> DbResult<InstanceReadiness> {
        if !matches!(
            state,
            "draft" | "installing" | "preparing" | "ready" | "assigned" | "needs-attention"
        ) {
            return Err("invalid instance readiness state".into());
        }
        let now = Utc::now().to_rfc3339();
        self.connect()?
            .execute(
                "INSERT INTO instance_readiness(instance_id,state,package_staged,rdp_verified,media_detached,baseline_snapshot_id,finalized_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,CASE WHEN ?2 IN ('ready','assigned') THEN ?7 ELSE NULL END,?7) ON CONFLICT(instance_id) DO UPDATE SET state=excluded.state,package_staged=excluded.package_staged,rdp_verified=excluded.rdp_verified,media_detached=excluded.media_detached,baseline_snapshot_id=excluded.baseline_snapshot_id,finalized_at=CASE WHEN excluded.state IN ('ready','assigned') THEN COALESCE(instance_readiness.finalized_at,excluded.updated_at) ELSE instance_readiness.finalized_at END,updated_at=excluded.updated_at",
                params![instance_id,state,package_staged,rdp_verified,media_detached,baseline_snapshot_id,now],
            )
            .map_err(|error| error.to_string())?;
        self.ensure_readiness(instance_id, package_staged)
    }

    pub fn record_assignment_override(
        &self,
        instance_id: &str,
        reason: &str,
        admin_id: &str,
    ) -> DbResult<()> {
        let reason = reason.trim();
        if reason.len() < 8 || reason.len() > 500 {
            return Err("assignment override reason must contain 8-500 characters".into());
        }
        let now = Utc::now().to_rfc3339();
        self.connect()?
            .execute(
                "UPDATE instance_readiness SET assignment_override_reason=?2,assignment_override_at=?3,assignment_override_by=?4,updated_at=?3 WHERE instance_id=?1",
                params![instance_id, reason, now, admin_id],
            )
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub fn heartbeat_presence(
        &self,
        session_id: &str,
        instance_id: &str,
        actor_kind: &str,
        email: &str,
        desktop_connected: bool,
    ) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        self.connect()?
            .execute(
                "INSERT INTO presence(session_id,instance_id,actor_kind,email,workspace_open,desktop_connected,connected_at,last_seen_at) VALUES(?1,?2,?3,?4,1,?5,CASE WHEN ?5=1 THEN ?6 ELSE NULL END,?6) ON CONFLICT(session_id) DO UPDATE SET workspace_open=1,desktop_connected=?5,connected_at=CASE WHEN ?5=1 THEN COALESCE(presence.connected_at,?6) ELSE presence.connected_at END,last_seen_at=?6,email=?4,actor_kind=?3",
                params![session_id,instance_id,actor_kind,email,desktop_connected,now],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    pub fn list_presence(&self, instance_id: &str) -> DbResult<Vec<PresenceRecord>> {
        let cutoff = (Utc::now() - chrono::Duration::seconds(45)).to_rfc3339();
        let connection = self.connect()?;
        connection
            .execute("DELETE FROM presence WHERE last_seen_at<?1", [&cutoff])
            .map_err(|error| error.to_string())?;
        let mut statement = connection
            .prepare("SELECT session_id,instance_id,actor_kind,email,workspace_open,desktop_connected,connected_at,last_seen_at FROM presence WHERE instance_id=?1 ORDER BY desktop_connected DESC,last_seen_at DESC")
            .map_err(|error| error.to_string())?;
        let presence = statement
            .query_map([instance_id], presence_from_row)
            .map_err(|error| error.to_string())?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())?;
        Ok(presence)
    }

    pub fn clear_presence(&self, session_id: &str) -> DbResult<()> {
        self.connect()?
            .execute("DELETE FROM presence WHERE session_id=?1", [session_id])
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    pub fn upsert_snapshot(&self, record: &SnapshotRecord) -> DbResult<()> {
        self.connect()?.execute(
            "INSERT INTO snapshot_records(snapshot_id,instance_id,owner_kind,owner_id,protected,fellow_visible,credential_revision,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8) ON CONFLICT(snapshot_id) DO UPDATE SET owner_kind=excluded.owner_kind,owner_id=excluded.owner_id,protected=excluded.protected,fellow_visible=excluded.fellow_visible,credential_revision=excluded.credential_revision",
            params![record.snapshot_id,record.instance_id,record.owner_kind,record.owner_id,record.protected,record.fellow_visible,record.credential_revision,record.created_at],
        ).map(|_| ()).map_err(|error| error.to_string())
    }

    pub fn snapshot_record(&self, snapshot_id: &str) -> DbResult<Option<SnapshotRecord>> {
        self.connect()?.query_row(
            "SELECT snapshot_id,instance_id,owner_kind,owner_id,protected,fellow_visible,credential_revision,created_at FROM snapshot_records WHERE snapshot_id=?1",
            [snapshot_id], snapshot_from_row,
        ).optional().map_err(|error| error.to_string())
    }

    pub fn snapshot_records_for_instance(
        &self,
        instance_id: &str,
    ) -> DbResult<Vec<SnapshotRecord>> {
        let connection = self.connect()?;
        let mut statement = connection.prepare(
            "SELECT snapshot_id,instance_id,owner_kind,owner_id,protected,fellow_visible,credential_revision,created_at FROM snapshot_records WHERE instance_id=?1 ORDER BY created_at DESC",
        ).map_err(|error| error.to_string())?;
        let rows = statement
            .query_map([instance_id], snapshot_from_row)
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }

    pub fn update_snapshot_policy(
        &self,
        snapshot_id: &str,
        protected: bool,
        fellow_visible: bool,
    ) -> DbResult<()> {
        self.connect()?
            .execute(
                "UPDATE snapshot_records SET protected=?2,fellow_visible=?3 WHERE snapshot_id=?1",
                params![snapshot_id, protected, fellow_visible],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    pub fn delete_snapshot_record(&self, snapshot_id: &str) -> DbResult<()> {
        self.connect()?
            .execute(
                "DELETE FROM snapshot_records WHERE snapshot_id=?1",
                [snapshot_id],
            )
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    pub fn fellow_snapshot_usage(&self, instance_id: &str, owner_id: &str) -> DbResult<(u32, u64)> {
        self.connect()?.query_row(
            "SELECT COUNT(*),COALESCE(SUM(CAST(json_extract(result_json,'$.archiveBytes') AS INTEGER)),0) FROM snapshot_records LEFT JOIN jobs ON json_extract(jobs.result_json,'$.id')=snapshot_records.snapshot_id WHERE snapshot_records.instance_id=?1 AND owner_kind='fellow' AND owner_id=?2",
            params![instance_id, owner_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).map_err(|error| error.to_string())
    }

    pub fn insert_job(&self, job: &JobRecord) -> DbResult<()> {
        let result_json = job.result.as_ref().map(|value| value.to_string());
        let mut connection = self.connect()?;
        let transaction = connection
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(|error| error.to_string())?;
        if let Some(instance_id) = job.instance_id.as_deref() {
            let active: bool = transaction
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM jobs WHERE instance_id=?1 AND status IN ('queued','running'))",
                    [instance_id],
                    |row| row.get(0),
                )
                .map_err(|error| error.to_string())?;
            if active {
                return Err("another operation is already active for this VM".into());
            }
        }
        transaction.execute(
            "INSERT INTO jobs(id,kind,instance_id,actor_kind,actor_id,status,phase,current,total,output_bytes,bytes_per_second,eta_seconds,message,restart_after,cancellable,integrity_uncertain,error,result_json,created_at,started_at,finished_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,?20,?21)",
            params![job.id,job.kind,job.instance_id,job.actor_kind,job.actor_id,job.status,job.phase,job.current,job.total,job.output_bytes,job.bytes_per_second,job.eta_seconds,job.message,job.restart_after,job.cancellable,job.integrity_uncertain,job.error,result_json,job.created_at,job.started_at,job.finished_at],
        ).map_err(|error| error.to_string())?;
        transaction.commit().map_err(|error| error.to_string())
    }

    pub fn job(&self, id: &str) -> DbResult<Option<JobRecord>> {
        self.connect()?.query_row(
            "SELECT id,kind,instance_id,actor_kind,actor_id,status,phase,current,total,output_bytes,bytes_per_second,eta_seconds,message,restart_after,cancellable,integrity_uncertain,error,result_json,created_at,started_at,finished_at FROM jobs WHERE id=?1",
            [id], job_from_row,
        ).optional().map_err(|error| error.to_string())
    }

    pub fn active_job_for_instance(
        &self,
        instance_id: &str,
        actor_kind: &str,
        actor_id: &str,
    ) -> DbResult<Option<JobRecord>> {
        self.connect()?.query_row(
            "SELECT id,kind,instance_id,actor_kind,actor_id,status,phase,current,total,output_bytes,bytes_per_second,eta_seconds,message,restart_after,cancellable,integrity_uncertain,error,result_json,created_at,started_at,finished_at FROM jobs WHERE instance_id=?1 AND status IN ('queued','running') AND (?2='admin' OR (actor_kind=?2 AND actor_id=?3)) ORDER BY created_at DESC LIMIT 1",
            params![instance_id,actor_kind,actor_id],
            job_from_row,
        ).optional().map_err(|error| error.to_string())
    }

    pub fn active_job_for_actor(
        &self,
        actor_kind: &str,
        actor_id: &str,
    ) -> DbResult<Option<JobRecord>> {
        self.connect()?.query_row(
            "SELECT id,kind,instance_id,actor_kind,actor_id,status,phase,current,total,output_bytes,bytes_per_second,eta_seconds,message,restart_after,cancellable,integrity_uncertain,error,result_json,created_at,started_at,finished_at FROM jobs WHERE actor_kind=?1 AND actor_id=?2 AND status IN ('queued','running') ORDER BY created_at DESC LIMIT 1",
            params![actor_kind,actor_id],
            job_from_row,
        ).optional().map_err(|error| error.to_string())
    }

    pub fn active_job_for_instance_any(&self, instance_id: &str) -> DbResult<Option<JobRecord>> {
        self.connect()?.query_row(
            "SELECT id,kind,instance_id,actor_kind,actor_id,status,phase,current,total,output_bytes,bytes_per_second,eta_seconds,message,restart_after,cancellable,integrity_uncertain,error,result_json,created_at,started_at,finished_at FROM jobs WHERE instance_id=?1 AND status IN ('queued','running') ORDER BY created_at DESC LIMIT 1",
            [instance_id],
            job_from_row,
        ).optional().map_err(|error| error.to_string())
    }

    pub fn update_job(&self, job: &JobRecord) -> DbResult<()> {
        self.connect()?.execute(
            "UPDATE jobs SET status=?2,phase=?3,current=?4,total=?5,output_bytes=?6,bytes_per_second=?7,eta_seconds=?8,message=?9,restart_after=?10,cancellable=?11,integrity_uncertain=?12,error=?13,result_json=?14,started_at=?15,finished_at=?16 WHERE id=?1",
            params![job.id,job.status,job.phase,job.current,job.total,job.output_bytes,job.bytes_per_second,job.eta_seconds,job.message,job.restart_after,job.cancellable,job.integrity_uncertain,job.error,job.result.as_ref().map(|value| value.to_string()),job.started_at,job.finished_at],
        ).map(|_| ()).map_err(|error| error.to_string())
    }

    pub fn set_job_restart_after(&self, id: &str, value: bool) -> DbResult<()> {
        self.connect()?.execute(
            "UPDATE jobs SET restart_after=?2 WHERE id=?1 AND kind='snapshot' AND status IN ('queued','running') AND phase!='committing'",
            params![id,value],
        ).and_then(|count| if count == 1 { Ok(()) } else { Err(rusqlite::Error::QueryReturnedNoRows) })
        .map_err(|_| "the restart option can no longer be changed".into())
    }

    fn reconcile_interrupted_jobs(&self) -> DbResult<()> {
        let now = Utc::now().to_rfc3339();
        self.connect()?.execute(
            "UPDATE jobs SET status='interrupted',phase='interrupted',cancellable=0,error='controller restarted while this job was active; runtime state was reconciled without replaying the operation',finished_at=?1 WHERE status IN ('queued','running')",
            [now],
        ).map(|_| ()).map_err(|error| error.to_string())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn audit(
        &self,
        actor_kind: &str,
        actor_id: &str,
        instance_id: Option<&str>,
        action: &str,
        outcome: &str,
        detail: &str,
        remote_address: Option<&str>,
    ) -> DbResult<()> {
        self.connect()?.execute(
            "INSERT INTO audit_events(created_at,actor_kind,actor_id,instance_id,action,outcome,detail,remote_address) VALUES(?1,?2,?3,?4,?5,?6,?7,?8)",
            params![Utc::now().to_rfc3339(),actor_kind,actor_id,instance_id,action,outcome,detail,remote_address],
        ).map(|_| ()).map_err(|error| error.to_string())
    }

    pub fn list_audit(&self, instance_id: Option<&str>, limit: u32) -> DbResult<Vec<AuditEvent>> {
        let connection = self.connect()?;
        let sql = if instance_id.is_some() {
            "SELECT id,created_at,actor_kind,actor_id,instance_id,action,outcome,detail,remote_address FROM audit_events WHERE instance_id=?1 ORDER BY id DESC LIMIT ?2"
        } else {
            "SELECT id,created_at,actor_kind,actor_id,instance_id,action,outcome,detail,remote_address FROM audit_events WHERE ?1 IS NULL ORDER BY id DESC LIMIT ?2"
        };
        let mut statement = connection.prepare(sql).map_err(|error| error.to_string())?;
        let rows = statement
            .query_map(params![instance_id, limit.clamp(1, 1000)], |row| {
                Ok(AuditEvent {
                    id: row.get(0)?,
                    created_at: row.get(1)?,
                    actor_kind: row.get(2)?,
                    actor_id: row.get(3)?,
                    instance_id: row.get(4)?,
                    action: row.get(5)?,
                    outcome: row.get(6)?,
                    detail: row.get(7)?,
                    remote_address: row.get(8)?,
                })
            })
            .map_err(|error| error.to_string())?;
        rows.collect::<Result<Vec<_>, _>>()
            .map_err(|error| error.to_string())
    }

    pub fn insert_credential(&self, credential: &CredentialRevision) -> DbResult<()> {
        let mut connection = self.connect()?;
        let transaction = connection
            .transaction()
            .map_err(|error| error.to_string())?;
        if credential.active {
            transaction
                .execute(
                    "UPDATE credential_revisions SET active=0 WHERE instance_id=?1",
                    [&credential.instance_id],
                )
                .map_err(|error| error.to_string())?;
        }
        transaction.execute(
            "INSERT INTO credential_revisions(id,instance_id,username,nonce,ciphertext,active,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7)",
            params![credential.id,credential.instance_id,credential.username,credential.nonce,credential.ciphertext,credential.active,Utc::now().to_rfc3339()],
        ).map_err(|error| error.to_string())?;
        transaction.commit().map_err(|error| error.to_string())
    }

    pub fn active_credential(&self, instance_id: &str) -> DbResult<Option<CredentialRevision>> {
        self.connect()?.query_row(
            "SELECT id,instance_id,username,nonce,ciphertext,active FROM credential_revisions WHERE instance_id=?1 AND active=1",
            [instance_id], credential_from_row,
        ).optional().map_err(|error| error.to_string())
    }

    pub fn credential(&self, id: &str) -> DbResult<Option<CredentialRevision>> {
        self.connect()?.query_row(
            "SELECT id,instance_id,username,nonce,ciphertext,active FROM credential_revisions WHERE id=?1",
            [id], credential_from_row,
        ).optional().map_err(|error| error.to_string())
    }

    pub fn activate_credential(&self, instance_id: &str, id: &str) -> DbResult<()> {
        let mut connection = self.connect()?;
        let transaction = connection
            .transaction()
            .map_err(|error| error.to_string())?;
        let belongs: bool = transaction
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM credential_revisions WHERE id=?1 AND instance_id=?2)",
                params![id, instance_id],
                |row| row.get(0),
            )
            .map_err(|error| error.to_string())?;
        if !belongs {
            return Err("credential revision does not belong to this instance".into());
        }
        transaction
            .execute(
                "UPDATE credential_revisions SET active=0 WHERE instance_id=?1",
                [instance_id],
            )
            .map_err(|error| error.to_string())?;
        transaction
            .execute("UPDATE credential_revisions SET active=1 WHERE id=?1", [id])
            .map_err(|error| error.to_string())?;
        transaction.commit().map_err(|error| error.to_string())
    }

    pub fn insert_restore_record(&self, record: &RestoreRecord) -> DbResult<()> {
        self.connect()?.execute(
            "INSERT INTO restore_records(id,instance_id,rollback_id,actor_kind,actor_id,source_snapshot_id,previous_credential_revision,used,created_at) VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9)",
            params![record.id,record.instance_id,record.rollback_id,record.actor_kind,record.actor_id,record.source_snapshot_id,record.previous_credential_revision,record.used,record.created_at],
        ).map(|_| ()).map_err(|error| error.to_string())
    }

    pub fn latest_undo(
        &self,
        instance_id: &str,
        actor_kind: &str,
        _actor_id: &str,
    ) -> DbResult<Option<RestoreRecord>> {
        self.connect()?.query_row(
            "SELECT id,instance_id,rollback_id,actor_kind,actor_id,source_snapshot_id,previous_credential_revision,used,created_at FROM restore_records WHERE instance_id=?1 AND used=0 AND (?2='admin' OR (?2='fellow' AND actor_kind='fellow')) ORDER BY created_at DESC LIMIT 1",
            params![instance_id,actor_kind], restore_from_row,
        ).optional().map_err(|error| error.to_string())
    }

    pub fn mark_undo_used(&self, record_id: &str) -> DbResult<()> {
        self.connect()?
            .execute("UPDATE restore_records SET used=1 WHERE id=?1", [record_id])
            .map(|_| ())
            .map_err(|error| error.to_string())
    }

    pub fn delete_instance_state(&self, instance_id: &str) -> DbResult<()> {
        let mut connection = self.connect()?;
        let transaction = connection
            .transaction()
            .map_err(|error| error.to_string())?;
        for statement in [
            "DELETE FROM presence WHERE instance_id=?1",
            "DELETE FROM instance_readiness WHERE instance_id=?1",
            "DELETE FROM sessions WHERE instance_id=?1",
            "DELETE FROM access_grants WHERE instance_id=?1",
            "DELETE FROM instance_policies WHERE instance_id=?1",
            "DELETE FROM snapshot_records WHERE instance_id=?1",
            "DELETE FROM restore_records WHERE instance_id=?1",
            "DELETE FROM credential_revisions WHERE instance_id=?1",
        ] {
            transaction
                .execute(statement, [instance_id])
                .map_err(|error| error.to_string())?;
        }
        transaction.commit().map_err(|error| error.to_string())
    }
}

fn policy_from_row(row: &Row<'_>) -> rusqlite::Result<InstancePolicy> {
    Ok(InstancePolicy {
        instance_id: row.get(0)?,
        fellow_snapshot_quota: row.get(1)?,
        max_snapshot_bytes: row.get(2)?,
        fellow_can_start: row.get(3)?,
        fellow_can_stop: row.get(4)?,
        fellow_can_restart: row.get(5)?,
        fellow_can_snapshot: row.get(6)?,
        clipboard_allowed: row.get(7)?,
        clipboard_default: row.get(8)?,
        auto_stop_minutes: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn access_grant_from_row(row: &Row<'_>) -> rusqlite::Result<AccessGrant> {
    Ok(AccessGrant {
        id: row.get(0)?,
        instance_id: row.get(1)?,
        public_id: row.get(2)?,
        username: row.get(3)?,
        assigned_email: row.get(4)?,
        enabled: row.get(5)?,
        expires_at: row.get(6)?,
        credential_revision: row.get(7)?,
        created_at: row.get(8)?,
        updated_at: row.get(9)?,
    })
}

fn access_grant_with_hash_from_row(row: &Row<'_>) -> rusqlite::Result<AccessGrantWithHash> {
    Ok(AccessGrantWithHash {
        grant: AccessGrant {
            id: row.get(0)?,
            instance_id: row.get(1)?,
            public_id: row.get(2)?,
            username: row.get(3)?,
            assigned_email: row.get(4)?,
            enabled: row.get(6)?,
            expires_at: row.get(7)?,
            credential_revision: row.get(8)?,
            created_at: row.get(9)?,
            updated_at: row.get(10)?,
        },
        password_hash: row.get(5)?,
    })
}

fn admin_from_row(row: &Row<'_>) -> rusqlite::Result<AdminAccount> {
    Ok(AdminAccount {
        id: row.get(0)?,
        email: row.get(1)?,
        display_name: row.get(2)?,
        active: row.get(3)?,
        must_change_password: row.get(4)?,
        created_at: row.get(5)?,
        last_login_at: row.get(6)?,
    })
}

fn readiness_from_row(row: &Row<'_>) -> rusqlite::Result<InstanceReadiness> {
    Ok(InstanceReadiness {
        instance_id: row.get(0)?,
        state: row.get(1)?,
        package_staged: row.get(2)?,
        rdp_verified: row.get(3)?,
        media_detached: row.get(4)?,
        baseline_snapshot_id: row.get(5)?,
        finalized_at: row.get(6)?,
        assignment_override_reason: row.get(7)?,
        assignment_override_at: row.get(8)?,
        assignment_override_by: row.get(9)?,
        updated_at: row.get(10)?,
    })
}

fn presence_from_row(row: &Row<'_>) -> rusqlite::Result<PresenceRecord> {
    Ok(PresenceRecord {
        session_id: row.get(0)?,
        instance_id: row.get(1)?,
        actor_kind: row.get(2)?,
        email: row.get(3)?,
        workspace_open: row.get(4)?,
        desktop_connected: row.get(5)?,
        connected_at: row.get(6)?,
        last_seen_at: row.get(7)?,
    })
}

fn snapshot_from_row(row: &Row<'_>) -> rusqlite::Result<SnapshotRecord> {
    Ok(SnapshotRecord {
        snapshot_id: row.get(0)?,
        instance_id: row.get(1)?,
        owner_kind: row.get(2)?,
        owner_id: row.get(3)?,
        protected: row.get(4)?,
        fellow_visible: row.get(5)?,
        credential_revision: row.get(6)?,
        created_at: row.get(7)?,
    })
}

fn job_from_row(row: &Row<'_>) -> rusqlite::Result<JobRecord> {
    let result_json: Option<String> = row.get(17)?;
    Ok(JobRecord {
        id: row.get(0)?,
        kind: row.get(1)?,
        instance_id: row.get(2)?,
        actor_kind: row.get(3)?,
        actor_id: row.get(4)?,
        status: row.get(5)?,
        phase: row.get(6)?,
        current: row.get(7)?,
        total: row.get(8)?,
        output_bytes: row.get(9)?,
        bytes_per_second: row.get(10)?,
        eta_seconds: row.get(11)?,
        message: row.get(12)?,
        restart_after: row.get(13)?,
        cancellable: row.get(14)?,
        integrity_uncertain: row.get(15)?,
        error: row.get(16)?,
        result: result_json.and_then(|value| serde_json::from_str(&value).ok()),
        created_at: row.get(18)?,
        started_at: row.get(19)?,
        finished_at: row.get(20)?,
    })
}

fn credential_from_row(row: &Row<'_>) -> rusqlite::Result<CredentialRevision> {
    Ok(CredentialRevision {
        id: row.get(0)?,
        instance_id: row.get(1)?,
        username: row.get(2)?,
        nonce: row.get(3)?,
        ciphertext: row.get(4)?,
        active: row.get(5)?,
    })
}

fn restore_from_row(row: &Row<'_>) -> rusqlite::Result<RestoreRecord> {
    Ok(RestoreRecord {
        id: row.get(0)?,
        instance_id: row.get(1)?,
        rollback_id: row.get(2)?,
        actor_kind: row.get(3)?,
        actor_id: row.get(4)?,
        source_snapshot_id: row.get(5)?,
        previous_credential_revision: row.get(6)?,
        used: row.get(7)?,
        created_at: row.get(8)?,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_is_idempotent_and_interrupted_jobs_are_reconciled() {
        let directory = tempfile::tempdir().unwrap();
        let db = ControlDb::open(directory.path()).unwrap();
        ControlDb::open(directory.path()).unwrap();
        let job = JobRecord {
            id: "job-1".into(),
            kind: "start".into(),
            instance_id: Some("vm-1".into()),
            actor_kind: "admin".into(),
            actor_id: "admin-1".into(),
            status: "running".into(),
            phase: "starting".into(),
            current: 0,
            total: 0,
            output_bytes: 0,
            bytes_per_second: 0,
            eta_seconds: None,
            message: "Starting".into(),
            restart_after: false,
            cancellable: false,
            integrity_uncertain: false,
            error: None,
            result: None,
            created_at: Utc::now().to_rfc3339(),
            started_at: None,
            finished_at: None,
        };
        db.insert_job(&job).unwrap();
        db.reconcile_interrupted_jobs().unwrap();
        assert_eq!(db.job("job-1").unwrap().unwrap().status, "interrupted");
    }

    #[test]
    fn default_policy_has_three_fellow_snapshots_and_no_auto_stop() {
        let directory = tempfile::tempdir().unwrap();
        let db = ControlDb::open(directory.path()).unwrap();
        let policy = db.ensure_policy("vm-1").unwrap();
        assert_eq!(policy.fellow_snapshot_quota, 3);
        assert_eq!(policy.auto_stop_minutes, None);
    }

    #[test]
    fn only_one_active_operation_is_admitted_per_instance() {
        let directory = tempfile::tempdir().unwrap();
        let db = ControlDb::open(directory.path()).unwrap();
        let first = JobRecord {
            id: "job-1".into(),
            kind: "start".into(),
            instance_id: Some("vm-1".into()),
            actor_kind: "admin".into(),
            actor_id: "admin-1".into(),
            status: "queued".into(),
            phase: "queued".into(),
            current: 0,
            total: 0,
            output_bytes: 0,
            bytes_per_second: 0,
            eta_seconds: None,
            message: "Queued".into(),
            restart_after: false,
            cancellable: false,
            integrity_uncertain: false,
            error: None,
            result: None,
            created_at: Utc::now().to_rfc3339(),
            started_at: None,
            finished_at: None,
        };
        db.insert_job(&first).unwrap();
        let mut second = first.clone();
        second.id = "job-2".into();
        assert!(db
            .insert_job(&second)
            .unwrap_err()
            .contains("already active"));
        let mut completed = first;
        completed.status = "succeeded".into();
        completed.phase = "complete".into();
        db.update_job(&completed).unwrap();
        db.insert_job(&second).unwrap();
    }

    #[test]
    fn automatic_power_down_limit_is_bounded() {
        let directory = tempfile::tempdir().unwrap();
        let db = ControlDb::open(directory.path()).unwrap();
        let mut policy = db.ensure_policy("vm-1").unwrap();
        policy.auto_stop_minutes = Some(60);
        assert_eq!(
            db.update_policy(&policy).unwrap().auto_stop_minutes,
            Some(60)
        );
        policy.auto_stop_minutes = Some(10_081);
        assert!(db.update_policy(&policy).is_err());
    }

    #[test]
    fn directly_finalized_assigned_state_records_completion_time() {
        let directory = tempfile::tempdir().unwrap();
        let db = ControlDb::open(directory.path()).unwrap();
        let readiness = db
            .update_readiness("vm-1", "assigned", true, true, true, Some("baseline-1"))
            .unwrap();
        assert!(readiness.finalized_at.is_some());
    }
}
