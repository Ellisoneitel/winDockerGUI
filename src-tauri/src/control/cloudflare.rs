use super::{
    access::normalize_email,
    db::{CloudflareObservationRecord, CloudflareSyncRecord, ControlDb},
};
use chrono::Utc;
use reqwest::{header::RETRY_AFTER, Method, StatusCode};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::sync::{Mutex, Notify};
use tracing::{info, warn};
use zeroize::Zeroize;

const CLOUDFLARE_API_BASE: &str = "https://api.cloudflare.com/client/v4";
const ADMIN_POLICY_NAME: &str = "WinDocker managed administrators";
const FELLOW_POLICY_NAME: &str = "WinDocker managed VM access";
const MAX_RESPONSE_BYTES: u64 = 1024 * 1024;
const MAX_RETRY_SECONDS: u64 = 3600;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudflareSyncMode {
    Disabled,
    Observe,
    Manage,
}

impl CloudflareSyncMode {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value.trim().to_ascii_lowercase().as_str() {
            "disabled" => Ok(Self::Disabled),
            "observe" => Ok(Self::Observe),
            "manage" => Ok(Self::Manage),
            _ => Err("WINDOCKER_CF_SYNC_MODE must be disabled, observe, or manage".into()),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "disabled",
            Self::Observe => "observe",
            Self::Manage => "manage",
        }
    }
}

#[derive(Debug, Clone)]
pub struct CloudflareSyncConfig {
    pub mode: CloudflareSyncMode,
    pub account_id: Option<String>,
    pub token_file: PathBuf,
    pub admin_host: String,
    pub fellow_host: String,
    pub admin_audience: String,
    pub fellow_audience: String,
    pub interval: Duration,
    api_base: String,
}

impl CloudflareSyncConfig {
    pub fn production(
        mode: CloudflareSyncMode,
        account_id: Option<String>,
        token_file: PathBuf,
        admin_host: String,
        fellow_host: String,
        admin_audience: String,
        fellow_audience: String,
        interval: Duration,
    ) -> Self {
        Self {
            mode,
            account_id,
            token_file,
            admin_host,
            fellow_host,
            admin_audience,
            fellow_audience,
            interval,
            api_base: CLOUDFLARE_API_BASE.into(),
        }
    }
}

#[derive(Clone)]
pub struct CloudflareSyncService {
    inner: Arc<CloudflareSyncInner>,
}

struct CloudflareSyncInner {
    db: ControlDb,
    config: CloudflareSyncConfig,
    data_root: PathBuf,
    client: Option<CloudflareClient>,
    wake: Notify,
    reconcile_lock: Mutex<()>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudflarePolicyPreview {
    pub application_name: String,
    pub hostname: String,
    pub application_id: String,
    pub policy_id: String,
    pub policy_kind: String,
    pub current_name: String,
    pub proposed_name: String,
    pub current_emails: Vec<String>,
    pub desired_emails: Vec<String>,
    pub additions: Vec<String>,
    pub removals: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudflareSyncPreview {
    pub safe_to_manage: bool,
    pub warnings: Vec<String>,
    pub admin: CloudflarePolicyPreview,
    pub fellow: CloudflarePolicyPreview,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudflareSyncOverview {
    #[serde(flatten)]
    pub record: CloudflareSyncRecord,
    pub configured: bool,
    pub admin_hostname: String,
    pub fellow_hostname: String,
    pub membership_ready: bool,
}

#[derive(Debug, Clone)]
struct DiscoveredApplication {
    id: String,
    name: String,
    domain: String,
    audience: String,
}

#[derive(Debug, Clone)]
struct DiscoveredPolicy {
    id: String,
    name: String,
    kind: PolicyKind,
    emails: BTreeSet<String>,
    structure_hash: String,
    raw: Value,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PolicyKind {
    Application,
    Reusable,
}

impl PolicyKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Application => "application",
            Self::Reusable => "reusable",
        }
    }
}

#[derive(Debug, Clone)]
struct DiscoveredTopology {
    admin_app: DiscoveredApplication,
    fellow_app: DiscoveredApplication,
    admin_policy: DiscoveredPolicy,
    fellow_policy: DiscoveredPolicy,
}

#[derive(Debug, Clone)]
struct DesiredMembership {
    admins: BTreeSet<String>,
    fellows: BTreeSet<String>,
    admin_hash: String,
    fellow_hash: String,
}

#[derive(Debug)]
struct SyncError {
    message: String,
    pause: bool,
    retry_after: Option<Duration>,
}

impl SyncError {
    fn retry(message: impl Into<String>) -> Self {
        Self {
            message: sanitize_error(&message.into()),
            pause: false,
            retry_after: None,
        }
    }

    fn pause(message: impl Into<String>) -> Self {
        Self {
            message: sanitize_error(&message.into()),
            pause: true,
            retry_after: None,
        }
    }

    fn with_retry_after(mut self, retry_after: Option<Duration>) -> Self {
        self.retry_after = retry_after;
        self
    }
}

impl CloudflareSyncService {
    pub fn new(
        db: ControlDb,
        config: CloudflareSyncConfig,
        data_root: PathBuf,
    ) -> Result<Self, String> {
        let client = if config.mode == CloudflareSyncMode::Disabled {
            None
        } else {
            let account_id = config.account_id.as_deref().ok_or_else(|| {
                "WINDOCKER_CF_ACCOUNT_ID is required in observe or manage mode".to_string()
            })?;
            validate_account_id(account_id)?;
            let token = read_token(&config.token_file)?;
            Some(CloudflareClient::new(&config.api_base, token)?)
        };
        db.configure_cloudflare_sync(config.mode.as_str(), config.account_id.as_deref())?;
        Ok(Self {
            inner: Arc::new(CloudflareSyncInner {
                db,
                config,
                data_root,
                client,
                wake: Notify::new(),
                reconcile_lock: Mutex::new(()),
            }),
        })
    }

    pub fn mode(&self) -> CloudflareSyncMode {
        self.inner.config.mode
    }

    pub fn wake(&self) {
        self.inner.wake.notify_one();
    }

    pub fn mark_dirty(&self, reason: &str) -> Result<(), String> {
        self.inner.db.mark_cloudflare_sync_dirty(reason)?;
        self.wake();
        Ok(())
    }

    pub fn overview(&self) -> Result<CloudflareSyncOverview, String> {
        let record = self.inner.db.cloudflare_sync_state()?;
        let membership_ready = record.status == "synced"
            && record.desired_admin_hash == record.applied_admin_hash
            && record.desired_fellow_hash == record.applied_fellow_hash;
        Ok(CloudflareSyncOverview {
            configured: self.inner.client.is_some(),
            admin_hostname: self.inner.config.admin_host.clone(),
            fellow_hostname: self.inner.config.fellow_host.clone(),
            membership_ready,
            record,
        })
    }

    pub fn membership_status(&self, required: bool) -> String {
        if !required {
            return "not-required".into();
        }
        let Ok(overview) = self.overview() else {
            return "error".into();
        };
        match overview.record.mode.as_str() {
            "disabled" => "manual".into(),
            "observe" => "observing".into(),
            _ if overview.membership_ready => "synced".into(),
            _ => overview.record.status,
        }
    }

    pub async fn monitor(self) {
        if self.mode() == CloudflareSyncMode::Disabled {
            return;
        }
        let mut interval = tokio::time::interval(self.inner.config.interval);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            tokio::select! {
                _ = interval.tick() => {},
                _ = self.inner.wake.notified() => {},
            }
            if let Err(error) = self.run_once(false).await {
                warn!(%error, "Cloudflare Access policy reconciliation did not complete");
            }
        }
    }

    pub async fn test_connection(&self) -> Result<CloudflareSyncPreview, String> {
        let _guard = self.inner.reconcile_lock.lock().await;
        let record = self.inner.db.cloudflare_sync_state()?;
        self.discover_preview(&record)
            .await
            .map(|(_, _, preview)| preview)
            .map_err(|error| error.message)
    }

    pub async fn reconcile_now(&self) -> Result<CloudflareSyncOverview, String> {
        if self.mode() == CloudflareSyncMode::Disabled {
            return Err("Cloudflare synchronization is disabled in server configuration".into());
        }
        self.mark_dirty("manual administrator retry")?;
        self.run_once(true).await?;
        self.overview()
    }

    async fn run_once(&self, force: bool) -> Result<(), String> {
        if self.mode() == CloudflareSyncMode::Disabled {
            return Ok(());
        }
        let _guard = self.inner.reconcile_lock.lock().await;
        let record = self.inner.db.cloudflare_sync_state()?;
        if !force && record.status == "paused" {
            return Ok(());
        }
        if !force
            && record
                .next_attempt_at
                .is_some_and(|next| next > Utc::now().timestamp())
        {
            return Ok(());
        }
        self.inner.db.begin_cloudflare_sync_attempt()?;
        match self.reconcile_inner(&record).await {
            Ok(()) => Ok(()),
            Err(error) => {
                let attempts = record.attempt_count.saturating_add(1);
                let exponential = 5_u64.saturating_mul(2_u64.saturating_pow(attempts.min(6)));
                let retry_seconds = error
                    .retry_after
                    .unwrap_or_else(|| Duration::from_secs(exponential.min(300)));
                let retry_seconds = retry_seconds.as_secs().clamp(1, MAX_RETRY_SECONDS);
                let next = if error.pause {
                    None
                } else {
                    Some(Utc::now().timestamp().saturating_add(retry_seconds as i64))
                };
                let status = if error.pause { "paused" } else { "retrying" };
                self.inner
                    .db
                    .record_cloudflare_sync_failure(status, &error.message, next)?;
                let _ = self.inner.db.audit(
                    "system",
                    "cloudflare-sync",
                    None,
                    "cloudflare.sync",
                    status,
                    &error.message,
                    None,
                );
                Err(error.message)
            }
        }
    }

    async fn reconcile_inner(&self, previous: &CloudflareSyncRecord) -> Result<(), SyncError> {
        let (topology, desired, preview) = self.discover_preview(previous).await?;
        let initial_observation = observation(&self.inner.config, &topology, &desired)?;
        let has_changes = !preview.admin.additions.is_empty()
            || !preview.admin.removals.is_empty()
            || !preview.fellow.additions.is_empty()
            || !preview.fellow.removals.is_empty()
            || topology.admin_policy.name != ADMIN_POLICY_NAME
            || topology.fellow_policy.name != FELLOW_POLICY_NAME;

        if self.mode() == CloudflareSyncMode::Observe {
            self.inner
                .db
                .record_cloudflare_observation(&initial_observation, "observing", has_changes)
                .map_err(SyncError::retry)?;
            return Ok(());
        }

        if previous.adopted_at.is_none() && !preview.safe_to_manage {
            return Err(SyncError::pause(preview.warnings.join("; ")));
        }
        if previous.adopted_at.is_some() {
            ensure_structure_unchanged(previous, &topology)?;
        }

        let mut backed_up = false;
        if has_changes || previous.adopted_at.is_none() {
            backup_topology(&self.inner.data_root, &topology)?;
            backed_up = true;
        }
        if has_changes {
            let client = self.client()?;
            client
                .update_policy(
                    self.account_id()?,
                    &topology.fellow_app.id,
                    &topology.fellow_policy,
                    FELLOW_POLICY_NAME,
                    &desired.fellows,
                )
                .await?;
            client
                .update_policy(
                    self.account_id()?,
                    &topology.admin_app.id,
                    &topology.admin_policy,
                    ADMIN_POLICY_NAME,
                    &desired.admins,
                )
                .await?;
        }

        let verified = self.discover(previous).await?;
        if verified.admin_policy.name != ADMIN_POLICY_NAME
            || verified.fellow_policy.name != FELLOW_POLICY_NAME
            || verified.admin_policy.emails != desired.admins
            || verified.fellow_policy.emails != desired.fellows
        {
            return Err(SyncError::retry(
                "Cloudflare accepted the update but policy verification did not match the desired state",
            ));
        }
        let verified_observation = observation(&self.inner.config, &verified, &desired)?;
        self.inner
            .db
            .record_cloudflare_sync_success(&verified_observation, backed_up)
            .map_err(SyncError::retry)?;
        let detail = format!(
            "Cloudflare policies synchronized: {} administrators and {} total VM-access emails",
            desired.admins.len(),
            desired.fellows.len()
        );
        let _ = self.inner.db.audit(
            "system",
            "cloudflare-sync",
            None,
            "cloudflare.sync",
            "success",
            &detail,
            None,
        );
        info!(
            administrators = desired.admins.len(),
            vm_access = desired.fellows.len(),
            "Cloudflare Access policies synchronized"
        );
        Ok(())
    }

    async fn discover_preview(
        &self,
        previous: &CloudflareSyncRecord,
    ) -> Result<(DiscoveredTopology, DesiredMembership, CloudflareSyncPreview), SyncError> {
        let client = self.client()?;
        client.verify_token(self.account_id()?).await?;
        let topology = self.discover(previous).await?;
        let (admins, fellows) = self
            .inner
            .db
            .desired_cloudflare_emails(Utc::now().timestamp())
            .map_err(SyncError::retry)?;
        if admins.is_empty() {
            return Err(SyncError::pause(
                "refusing to manage Cloudflare because there is no active local administrator",
            ));
        }
        let desired = DesiredMembership {
            admin_hash: hash_emails(&admins),
            fellow_hash: hash_emails(&fellows),
            admins,
            fellows,
        };
        let mut warnings = Vec::new();
        if previous.adopted_at.is_none() {
            let unknown_admins = topology
                .admin_policy
                .emails
                .difference(&desired.admins)
                .cloned()
                .collect::<Vec<_>>();
            let unknown_fellows = topology
                .fellow_policy
                .emails
                .difference(&desired.fellows)
                .cloned()
                .collect::<Vec<_>>();
            if !unknown_admins.is_empty() {
                warnings.push(format!(
                    "the administrator policy contains emails that are not active local administrators: {}",
                    unknown_admins.join(", ")
                ));
            }
            if !unknown_fellows.is_empty() {
                warnings.push(format!(
                    "the VM-access policy contains emails that are not active administrators or assignments: {}",
                    unknown_fellows.join(", ")
                ));
            }
        }
        let preview = CloudflareSyncPreview {
            safe_to_manage: warnings.is_empty(),
            warnings,
            admin: policy_preview(
                &topology.admin_app,
                &topology.admin_policy,
                ADMIN_POLICY_NAME,
                &desired.admins,
            ),
            fellow: policy_preview(
                &topology.fellow_app,
                &topology.fellow_policy,
                FELLOW_POLICY_NAME,
                &desired.fellows,
            ),
        };
        Ok((topology, desired, preview))
    }

    async fn discover(
        &self,
        previous: &CloudflareSyncRecord,
    ) -> Result<DiscoveredTopology, SyncError> {
        let client = self.client()?;
        let account_id = self.account_id()?;
        let applications = client.list_applications(account_id).await?;
        let admin_app = select_application(
            &applications,
            &self.inner.config.admin_host,
            &self.inner.config.admin_audience,
            previous.admin_application_id.as_deref(),
        )?;
        let fellow_app = select_application(
            &applications,
            &self.inner.config.fellow_host,
            &self.inner.config.fellow_audience,
            previous.fellow_application_id.as_deref(),
        )?;
        if admin_app.id == fellow_app.id {
            return Err(SyncError::pause(
                "administrator and fellow hostnames resolve to the same Cloudflare Access application",
            ));
        }
        let reusable = client.list_reusable_policies(account_id).await?;
        let reusable_by_id = reusable
            .into_iter()
            .filter_map(|value| {
                let id = policy_id(&value)?.to_string();
                Some((id, value))
            })
            .collect::<BTreeMap<_, _>>();
        let admin_values = client
            .list_application_policies(account_id, &admin_app.id)
            .await?;
        let fellow_values = client
            .list_application_policies(account_id, &fellow_app.id)
            .await?;
        let admin_policy = select_policy(
            admin_values,
            &reusable_by_id,
            previous.admin_policy_id.as_deref(),
        )?;
        let fellow_policy = select_policy(
            fellow_values,
            &reusable_by_id,
            previous.fellow_policy_id.as_deref(),
        )?;
        if admin_policy.id == fellow_policy.id {
            return Err(SyncError::pause(
                "the two applications use the same Access policy; distinct managed policies are required",
            ));
        }
        for policy in [&admin_policy, &fellow_policy] {
            if policy.kind == PolicyKind::Reusable {
                let count = reusable_by_id
                    .get(&policy.id)
                    .and_then(|value| value.get("app_count"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                if count > 1 {
                    return Err(SyncError::pause(format!(
                        "Access policy {} is shared by {count} applications",
                        policy.id
                    )));
                }
            }
        }
        Ok(DiscoveredTopology {
            admin_app,
            fellow_app,
            admin_policy,
            fellow_policy,
        })
    }

    fn client(&self) -> Result<&CloudflareClient, SyncError> {
        self.inner
            .client
            .as_ref()
            .ok_or_else(|| SyncError::pause("Cloudflare synchronization is not configured"))
    }

    fn account_id(&self) -> Result<&str, SyncError> {
        self.inner
            .config
            .account_id
            .as_deref()
            .ok_or_else(|| SyncError::pause("Cloudflare Account ID is not configured"))
    }
}

fn select_application(
    values: &[Value],
    hostname: &str,
    audience: &str,
    expected_id: Option<&str>,
) -> Result<DiscoveredApplication, SyncError> {
    let expected_host = normalize_domain(hostname);
    let matches = values
        .iter()
        .filter(|value| {
            value
                .get("domain")
                .and_then(Value::as_str)
                .is_some_and(|domain| normalize_domain(domain) == expected_host)
        })
        .collect::<Vec<_>>();
    if matches.len() != 1 {
        return Err(SyncError::pause(format!(
            "expected exactly one Cloudflare Access application for {hostname}, found {}",
            matches.len()
        )));
    }
    let value = matches[0];
    let id = string_field(value, "id")?;
    validate_remote_id(id, "application")?;
    if expected_id.is_some_and(|expected| expected != id) {
        return Err(SyncError::pause(format!(
            "the Cloudflare application ID for {hostname} changed unexpectedly"
        )));
    }
    let observed_audience = value.get("aud").and_then(Value::as_str).unwrap_or_default();
    if !audience.is_empty() && !observed_audience.is_empty() && audience != observed_audience {
        return Err(SyncError::pause(format!(
            "the Cloudflare audience tag for {hostname} does not match the controller configuration"
        )));
    }
    Ok(DiscoveredApplication {
        id: id.to_string(),
        name: value
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or(hostname)
            .to_string(),
        domain: hostname.to_string(),
        audience: observed_audience.to_string(),
    })
}

fn select_policy(
    values: Vec<Value>,
    reusable: &BTreeMap<String, Value>,
    expected_id: Option<&str>,
) -> Result<DiscoveredPolicy, SyncError> {
    if values.len() != 1 {
        return Err(SyncError::pause(format!(
            "expected exactly one attached Access policy, found {}",
            values.len()
        )));
    }
    let app_value = values.into_iter().next().expect("length checked");
    let id = policy_id(&app_value)
        .ok_or_else(|| SyncError::pause("Cloudflare returned an Access policy without an ID"))?
        .to_string();
    if expected_id.is_some_and(|expected| expected != id) {
        return Err(SyncError::pause(
            "an attached Cloudflare Access policy ID changed unexpectedly",
        ));
    }
    let (raw, kind) = if let Some(value) = reusable.get(&id) {
        (value.clone(), PolicyKind::Reusable)
    } else {
        (app_value, PolicyKind::Application)
    };
    if raw.get("decision").and_then(Value::as_str) != Some("allow") {
        return Err(SyncError::pause(
            "the attached Access policy is not an Allow policy",
        ));
    }
    parse_email_policy(raw, kind)
}

fn parse_email_policy(raw: Value, kind: PolicyKind) -> Result<DiscoveredPolicy, SyncError> {
    let id = string_field(&raw, "id")?.to_string();
    validate_remote_id(&id, "policy")?;
    let name = string_field(&raw, "name")?.to_string();
    for field in ["exclude", "require"] {
        if raw
            .get(field)
            .and_then(Value::as_array)
            .is_some_and(|rules| !rules.is_empty())
        {
            return Err(SyncError::pause(format!(
                "policy {id} has a non-empty {field} rule and is not safe for automatic ownership"
            )));
        }
    }
    let rules = raw
        .get("include")
        .and_then(Value::as_array)
        .ok_or_else(|| SyncError::pause(format!("policy {id} has no Include rules")))?;
    if rules.is_empty() {
        return Err(SyncError::pause(format!(
            "policy {id} has no exact email members"
        )));
    }
    let mut emails = BTreeSet::new();
    for rule in rules {
        let object = rule.as_object().ok_or_else(|| {
            SyncError::pause(format!("policy {id} contains an invalid Include rule"))
        })?;
        if object.len() != 1 || !object.contains_key("email") {
            return Err(SyncError::pause(format!(
                "policy {id} contains a non-email Include selector"
            )));
        }
        let nested = object["email"].as_object().ok_or_else(|| {
            SyncError::pause(format!("policy {id} contains an invalid email selector"))
        })?;
        if nested.len() != 1 {
            return Err(SyncError::pause(format!(
                "policy {id} contains an unexpected email selector shape"
            )));
        }
        let email = nested
            .get("email")
            .and_then(Value::as_str)
            .and_then(normalize_email)
            .ok_or_else(|| SyncError::pause(format!("policy {id} contains an invalid email")))?;
        emails.insert(email);
    }
    Ok(DiscoveredPolicy {
        id,
        name,
        kind,
        emails,
        structure_hash: policy_structure_hash(&raw, kind)?,
        raw,
    })
}

fn ensure_structure_unchanged(
    previous: &CloudflareSyncRecord,
    topology: &DiscoveredTopology,
) -> Result<(), SyncError> {
    if previous
        .admin_structure_hash
        .as_deref()
        .is_some_and(|hash| hash != topology.admin_policy.structure_hash)
    {
        return Err(SyncError::pause(
            "administrator policy structure changed outside WinDocker; synchronization is paused",
        ));
    }
    if previous
        .fellow_structure_hash
        .as_deref()
        .is_some_and(|hash| hash != topology.fellow_policy.structure_hash)
    {
        return Err(SyncError::pause(
            "VM-access policy structure changed outside WinDocker; synchronization is paused",
        ));
    }
    Ok(())
}

fn policy_preview(
    app: &DiscoveredApplication,
    policy: &DiscoveredPolicy,
    proposed_name: &str,
    desired: &BTreeSet<String>,
) -> CloudflarePolicyPreview {
    CloudflarePolicyPreview {
        application_name: app.name.clone(),
        hostname: app.domain.clone(),
        application_id: app.id.clone(),
        policy_id: policy.id.clone(),
        policy_kind: policy.kind.as_str().into(),
        current_name: policy.name.clone(),
        proposed_name: proposed_name.into(),
        current_emails: policy.emails.iter().cloned().collect(),
        desired_emails: desired.iter().cloned().collect(),
        additions: desired.difference(&policy.emails).cloned().collect(),
        removals: policy.emails.difference(desired).cloned().collect(),
    }
}

fn observation(
    config: &CloudflareSyncConfig,
    topology: &DiscoveredTopology,
    desired: &DesiredMembership,
) -> Result<CloudflareObservationRecord, SyncError> {
    Ok(CloudflareObservationRecord {
        account_id: config
            .account_id
            .clone()
            .ok_or_else(|| SyncError::pause("Cloudflare Account ID is not configured"))?,
        admin_application_id: topology.admin_app.id.clone(),
        admin_policy_id: topology.admin_policy.id.clone(),
        admin_policy_kind: topology.admin_policy.kind.as_str().into(),
        admin_structure_hash: topology.admin_policy.structure_hash.clone(),
        fellow_application_id: topology.fellow_app.id.clone(),
        fellow_policy_id: topology.fellow_policy.id.clone(),
        fellow_policy_kind: topology.fellow_policy.kind.as_str().into(),
        fellow_structure_hash: topology.fellow_policy.structure_hash.clone(),
        desired_admin_hash: desired.admin_hash.clone(),
        desired_fellow_hash: desired.fellow_hash.clone(),
        desired_admin_count: desired.admins.len() as u32,
        desired_fellow_count: desired.fellows.len() as u32,
    })
}

fn policy_structure_hash(raw: &Value, kind: PolicyKind) -> Result<String, SyncError> {
    let mut payload = writable_policy_payload(raw, kind)?;
    let object = payload
        .as_object_mut()
        .ok_or_else(|| SyncError::pause("Access policy was not a JSON object"))?;
    object.remove("name");
    object.insert("include".into(), json!([{"email":{"email":"<managed>"}}]));
    Ok(hash_bytes(serde_json::to_vec(&payload).map_err(
        |error| SyncError::retry(format!("could not hash policy structure: {error}")),
    )?))
}

fn writable_policy_payload(raw: &Value, kind: PolicyKind) -> Result<Value, SyncError> {
    let source = raw
        .as_object()
        .ok_or_else(|| SyncError::pause("Access policy was not a JSON object"))?;
    let mut target = Map::new();
    for key in [
        "approval_groups",
        "approval_required",
        "connection_rules",
        "decision",
        "exclude",
        "include",
        "isolation_required",
        "mfa_config",
        "name",
        "purpose_justification_prompt",
        "purpose_justification_required",
        "require",
        "session_duration",
    ] {
        if let Some(value) = source.get(key) {
            target.insert(key.into(), value.clone());
        }
    }
    if kind == PolicyKind::Application {
        if let Some(value) = source.get("precedence") {
            target.insert("precedence".into(), value.clone());
        }
    }
    Ok(Value::Object(target))
}

fn email_rules(emails: &BTreeSet<String>) -> Vec<Value> {
    emails
        .iter()
        .map(|email| json!({"email": {"email": email}}))
        .collect()
}

fn hash_emails(emails: &BTreeSet<String>) -> String {
    hash_bytes(emails.iter().cloned().collect::<Vec<_>>().join("\n"))
}

fn hash_bytes(value: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(value.as_ref()))
}

fn policy_id(value: &Value) -> Option<&str> {
    value.get("id").and_then(Value::as_str)
}

fn string_field<'a>(value: &'a Value, field: &str) -> Result<&'a str, SyncError> {
    value
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| SyncError::pause(format!("Cloudflare response is missing {field}")))
}

fn normalize_domain(value: &str) -> String {
    value
        .trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .split('/')
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn validate_account_id(value: &str) -> Result<(), String> {
    if value.len() == 32 && value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err("WINDOCKER_CF_ACCOUNT_ID must be the 32-character Cloudflare Account ID".into())
    }
}

fn validate_remote_id(value: &str, kind: &str) -> Result<(), SyncError> {
    if (1..=128).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        Ok(())
    } else {
        Err(SyncError::pause(format!(
            "Cloudflare returned an unsafe {kind} identifier"
        )))
    }
}

fn read_token(path: &Path) -> Result<String, String> {
    let metadata = fs::symlink_metadata(path).map_err(|error| {
        format!(
            "could not read Cloudflare token metadata at {}: {error}",
            path.display()
        )
    })?;
    if metadata.file_type().is_symlink() || !metadata.is_file() {
        return Err(format!(
            "Cloudflare token path must be a regular non-symlink file: {}",
            path.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if metadata.uid() != 0 || metadata.mode() & 0o777 != 0o600 {
            return Err(format!(
                "Cloudflare token file must be root-owned with mode 0600: {}",
                path.display()
            ));
        }
    }
    let mut token = fs::read_to_string(path)
        .map_err(|error| format!("could not read Cloudflare token file: {error}"))?;
    let trimmed = token.trim().to_string();
    token.zeroize();
    if trimmed.len() < 20 || trimmed.len() > 4096 || trimmed.chars().any(char::is_whitespace) {
        return Err("Cloudflare token file does not contain one valid opaque token".into());
    }
    Ok(trimmed)
}

fn backup_topology(data_root: &Path, topology: &DiscoveredTopology) -> Result<(), SyncError> {
    let directory = data_root.join("cloudflare-policy-backups");
    fs::create_dir_all(&directory).map_err(|error| {
        SyncError::retry(format!(
            "could not create Cloudflare policy backup directory: {error}"
        ))
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700)).map_err(|error| {
            SyncError::retry(format!(
                "could not protect policy backup directory: {error}"
            ))
        })?;
    }
    let stamp = Utc::now().format("%Y%m%dT%H%M%S%.6fZ");
    for (label, policy) in [
        ("administrators", &topology.admin_policy),
        ("vm-access", &topology.fellow_policy),
    ] {
        let path = directory.join(format!("{stamp}-{label}-{}.json", policy.id));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut file = options.open(&path).map_err(|error| {
            SyncError::retry(format!(
                "could not create policy backup {}: {error}",
                path.display()
            ))
        })?;
        let body = serde_json::to_vec_pretty(&policy.raw).map_err(|error| {
            SyncError::retry(format!("could not encode policy backup: {error}"))
        })?;
        file.write_all(&body)
            .and_then(|_| file.sync_all())
            .map_err(|error| {
                SyncError::retry(format!("could not persist policy backup: {error}"))
            })?;
    }
    Ok(())
}

fn sanitize_error(value: &str) -> String {
    value
        .chars()
        .filter(|character| !character.is_control() || *character == ' ')
        .take(800)
        .collect()
}

struct CloudflareClient {
    http: reqwest::Client,
    base: String,
    token: ApiToken,
}

struct ApiToken(String);

impl Drop for ApiToken {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

#[derive(Debug, Deserialize)]
struct ApiEnvelope<T> {
    success: bool,
    result: Option<T>,
    #[serde(default)]
    errors: Vec<ApiMessage>,
}

#[derive(Debug, Deserialize)]
struct ApiMessage {
    #[serde(default)]
    code: u64,
    #[serde(default)]
    message: String,
}

impl CloudflareClient {
    fn new(base: &str, token: String) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(15))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent("WinDocker-Cloudflare-Sync/2.2")
            .build()
            .map_err(|error| format!("could not create Cloudflare API client: {error}"))?;
        Ok(Self {
            http,
            base: base.trim_end_matches('/').into(),
            token: ApiToken(token),
        })
    }

    async fn verify_token(&self, account_id: &str) -> Result<(), SyncError> {
        let value: Value = self
            .request(
                Method::GET,
                &format!("/accounts/{account_id}/tokens/verify"),
                None,
            )
            .await?;
        if value.get("status").and_then(Value::as_str) != Some("active") {
            return Err(SyncError::pause(
                "Cloudflare API token verification did not report an active token",
            ));
        }
        Ok(())
    }

    async fn list_applications(&self, account_id: &str) -> Result<Vec<Value>, SyncError> {
        self.list_paginated(&format!("/accounts/{account_id}/access/apps"))
            .await
    }

    async fn list_application_policies(
        &self,
        account_id: &str,
        application_id: &str,
    ) -> Result<Vec<Value>, SyncError> {
        self.list_paginated(&format!(
            "/accounts/{account_id}/access/apps/{application_id}/policies"
        ))
        .await
    }

    async fn list_reusable_policies(&self, account_id: &str) -> Result<Vec<Value>, SyncError> {
        self.list_paginated(&format!("/accounts/{account_id}/access/policies"))
            .await
    }

    async fn list_paginated(&self, path: &str) -> Result<Vec<Value>, SyncError> {
        const PAGE_SIZE: usize = 50;
        const MAX_PAGES: usize = 100;
        let mut values = Vec::new();
        for page in 1..=MAX_PAGES {
            let batch: Vec<Value> = self
                .request(
                    Method::GET,
                    &format!("{path}?per_page={PAGE_SIZE}&page={page}"),
                    None,
                )
                .await?;
            let complete = batch.len() < PAGE_SIZE;
            values.extend(batch);
            if complete {
                return Ok(values);
            }
        }
        Err(SyncError::pause(
            "Cloudflare discovery exceeded the 5,000-object safety limit",
        ))
    }

    async fn update_policy(
        &self,
        account_id: &str,
        application_id: &str,
        policy: &DiscoveredPolicy,
        name: &str,
        emails: &BTreeSet<String>,
    ) -> Result<(), SyncError> {
        let mut payload = writable_policy_payload(&policy.raw, policy.kind)?;
        let object = payload
            .as_object_mut()
            .ok_or_else(|| SyncError::pause("Access policy was not a JSON object"))?;
        object.insert("name".into(), Value::String(name.into()));
        object.insert("decision".into(), Value::String("allow".into()));
        object.insert("include".into(), Value::Array(email_rules(emails)));
        let path = match policy.kind {
            PolicyKind::Application => format!(
                "/accounts/{account_id}/access/apps/{application_id}/policies/{}",
                policy.id
            ),
            PolicyKind::Reusable => {
                format!("/accounts/{account_id}/access/policies/{}", policy.id)
            }
        };
        let _: Value = self.request(Method::PUT, &path, Some(payload)).await?;
        Ok(())
    }

    async fn request<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> Result<T, SyncError> {
        let mut request = self
            .http
            .request(method, format!("{}{}", self.base, path))
            .bearer_auth(&self.token.0)
            .header("Accept", "application/json");
        if let Some(body) = body {
            request = request.json(&body);
        }
        let mut response = request
            .send()
            .await
            .map_err(|error| SyncError::retry(format!("Cloudflare API request failed: {error}")))?;
        let status = response.status();
        let retry_after = response
            .headers()
            .get(RETRY_AFTER)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<u64>().ok())
            .map(Duration::from_secs);
        if response
            .content_length()
            .is_some_and(|bytes| bytes > MAX_RESPONSE_BYTES)
        {
            return Err(SyncError::pause(
                "Cloudflare API response exceeded the permitted size",
            ));
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.map_err(|error| {
            SyncError::retry(format!("could not read Cloudflare response: {error}"))
        })? {
            if bytes.len().saturating_add(chunk.len()) > MAX_RESPONSE_BYTES as usize {
                return Err(SyncError::pause(
                    "Cloudflare API response exceeded the permitted size",
                ));
            }
            bytes.extend_from_slice(&chunk);
        }
        let envelope: ApiEnvelope<T> = serde_json::from_slice(&bytes).map_err(|error| {
            if status.is_success() || is_transient_status(status) {
                SyncError::retry(format!("Cloudflare returned invalid JSON: {error}"))
                    .with_retry_after(retry_after)
            } else {
                SyncError::pause(format!(
                    "Cloudflare API returned {status} with an invalid response body"
                ))
            }
        })?;
        if !status.is_success() || !envelope.success {
            let detail = envelope
                .errors
                .iter()
                .map(|error| format!("{} {}", error.code, error.message))
                .collect::<Vec<_>>()
                .join("; ");
            let failure = if is_transient_status(status) {
                SyncError::retry(format!("Cloudflare API returned {status}: {detail}"))
            } else {
                SyncError::pause(format!("Cloudflare API returned {status}: {detail}"))
            };
            return Err(failure.with_retry_after(retry_after));
        }
        envelope
            .result
            .ok_or_else(|| SyncError::retry("Cloudflare response did not contain a result"))
    }
}

fn is_transient_status(status: StatusCode) -> bool {
    matches!(
        status,
        StatusCode::REQUEST_TIMEOUT
            | StatusCode::TOO_MANY_REQUESTS
            | StatusCode::BAD_GATEWAY
            | StatusCode::SERVICE_UNAVAILABLE
            | StatusCode::GATEWAY_TIMEOUT
    ) || status.is_server_error()
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        body::Bytes,
        extract::State as AxumState,
        http::{HeaderMap, Uri},
        Json, Router,
    };
    use std::{
        os::unix::fs::PermissionsExt,
        sync::{Arc, Mutex as StdMutex},
    };

    fn policy(id: &str, name: &str, emails: &[&str]) -> Value {
        json!({
            "id": id,
            "name": name,
            "decision": "allow",
            "include": emails.iter().map(|email| json!({"email":{"email":email}})).collect::<Vec<_>>(),
            "exclude": [],
            "require": [],
            "precedence": 1,
            "session_duration": "720h"
        })
    }

    #[test]
    fn exact_email_policy_is_normalized_and_hashed() {
        let parsed = parse_email_policy(
            policy("policy-1", "emails", &[" Person@Example.com "]),
            PolicyKind::Application,
        )
        .unwrap();
        assert_eq!(
            parsed.emails.into_iter().collect::<Vec<_>>(),
            vec!["person@example.com"]
        );
        assert_eq!(parsed.structure_hash.len(), 64);
    }

    #[test]
    fn non_email_include_rule_is_rejected() {
        let value = json!({
            "id":"policy-1",
            "name":"emails",
            "decision":"allow",
            "include":[{"everyone":{}}]
        });
        assert!(
            parse_email_policy(value, PolicyKind::Application)
                .unwrap_err()
                .pause
        );
    }

    #[test]
    fn email_hash_is_order_independent() {
        let first = BTreeSet::from(["a@example.com".into(), "b@example.com".into()]);
        let second = BTreeSet::from(["b@example.com".into(), "a@example.com".into()]);
        assert_eq!(hash_emails(&first), hash_emails(&second));
    }

    #[test]
    fn unsafe_remote_identifier_is_rejected_before_path_or_backup_use() {
        assert!(validate_remote_id("../../outside", "policy").is_err());
        assert!(validate_remote_id("safe-policy_123", "policy").is_ok());
    }

    #[test]
    fn multiple_attached_policies_are_rejected_even_when_one_is_exact_email() {
        let policies = vec![
            policy("policy-1", "emails", &["admin@example.com"]),
            json!({
                "id":"policy-2",
                "name":"broad access",
                "decision":"bypass",
                "include":[{"everyone":{}}]
            }),
        ];
        assert!(
            select_policy(policies, &BTreeMap::new(), None)
                .unwrap_err()
                .pause
        );
    }

    #[derive(Clone)]
    struct MockCloudflare {
        inner: Arc<StdMutex<MockCloudflareState>>,
    }

    struct MockCloudflareState {
        admin_policy: Value,
        fellow_policy: Value,
        writes: Vec<String>,
    }

    async fn mock_cloudflare(
        AxumState(state): AxumState<MockCloudflare>,
        method: axum::http::Method,
        uri: Uri,
        headers: HeaderMap,
        body: Bytes,
    ) -> Json<Value> {
        assert_eq!(
            headers
                .get("authorization")
                .and_then(|value| value.to_str().ok()),
            Some("Bearer test-cloudflare-token-value")
        );
        let path = uri.path();
        let mut state = state.inner.lock().unwrap();
        let result = if path.ends_with("/tokens/verify") {
            json!({"status":"active"})
        } else if method == axum::http::Method::GET && path.ends_with("/access/apps") {
            json!([
                {"id":"admin-app","name":"Administrators","domain":"admin-vms.example.com","aud":"admin-audience"},
                {"id":"fellow-app","name":"VM access","domain":"vms.example.com","aud":"fellow-audience"}
            ])
        } else if method == axum::http::Method::GET
            && path.ends_with("/access/apps/admin-app/policies")
        {
            json!([state.admin_policy.clone()])
        } else if method == axum::http::Method::GET
            && path.ends_with("/access/apps/fellow-app/policies")
        {
            json!([state.fellow_policy.clone()])
        } else if method == axum::http::Method::GET && path.ends_with("/access/policies") {
            json!([])
        } else if method == axum::http::Method::PUT {
            let mut payload: Value = serde_json::from_slice(&body).unwrap();
            let (id, target) = if path.ends_with("/admin-policy") {
                ("admin-policy", &mut state.admin_policy)
            } else if path.ends_with("/fellow-policy") {
                ("fellow-policy", &mut state.fellow_policy)
            } else {
                panic!("unexpected mock PUT path: {path}")
            };
            payload
                .as_object_mut()
                .unwrap()
                .insert("id".into(), Value::String(id.into()));
            *target = payload.clone();
            state.writes.push(id.into());
            payload
        } else {
            panic!("unexpected mock Cloudflare request: {method} {path}")
        };
        Json(json!({"success":true,"result":result,"errors":[]}))
    }

    #[tokio::test]
    async fn manage_mode_reconciles_both_existing_policies_against_mock_api() {
        let directory = tempfile::tempdir().unwrap();
        let db = ControlDb::open(directory.path()).unwrap();
        db.insert_admin(
            "admin-id",
            "admin@example.com",
            "Administrator",
            "unused-test-hash",
            false,
        )
        .unwrap();
        let now = Utc::now().to_rfc3339();
        db.insert_access_grant(
            &super::super::db::AccessGrant {
                id: "grant-id".into(),
                instance_id: "instance-id".into(),
                public_id: "public-id".into(),
                username: "fellow".into(),
                assigned_email: "fellow@example.com".into(),
                enabled: true,
                expires_at: None,
                credential_revision: "revision-id".into(),
                created_at: now.clone(),
                updated_at: now,
            },
            "unused-test-hash",
        )
        .unwrap();

        let mock = MockCloudflare {
            inner: Arc::new(StdMutex::new(MockCloudflareState {
                admin_policy: policy("admin-policy", "emails", &["admin@example.com"]),
                fellow_policy: policy("fellow-policy", "emails", &["admin@example.com"]),
                writes: Vec::new(),
            })),
        };
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let mock_server = mock.clone();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                Router::new()
                    .fallback(mock_cloudflare)
                    .with_state(mock_server),
            )
            .await
            .unwrap();
        });

        let token_path = directory.path().join("cloudflare-token");
        fs::write(&token_path, "test-cloudflare-token-value\n").unwrap();
        fs::set_permissions(&token_path, fs::Permissions::from_mode(0o600)).unwrap();
        let mut config = CloudflareSyncConfig::production(
            CloudflareSyncMode::Manage,
            Some("0123456789abcdef0123456789abcdef".into()),
            token_path,
            "admin-vms.example.com".into(),
            "vms.example.com".into(),
            "admin-audience".into(),
            "fellow-audience".into(),
            Duration::from_secs(60),
        );
        config.api_base = format!("http://{address}");
        let service =
            CloudflareSyncService::new(db, config, directory.path().to_path_buf()).unwrap();
        let overview = service.reconcile_now().await.unwrap();

        assert_eq!(overview.record.status, "synced");
        assert!(overview.membership_ready);
        assert_eq!(overview.record.desired_admin_count, 1);
        assert_eq!(overview.record.desired_fellow_count, 2);
        let state = mock.inner.lock().unwrap();
        assert_eq!(state.writes, vec!["fellow-policy", "admin-policy"]);
        assert_eq!(
            state.admin_policy["name"],
            Value::String(ADMIN_POLICY_NAME.into())
        );
        assert_eq!(
            state.fellow_policy["name"],
            Value::String(FELLOW_POLICY_NAME.into())
        );
        assert_eq!(state.fellow_policy["include"].as_array().unwrap().len(), 2);
        drop(state);
        assert_eq!(
            fs::read_dir(directory.path().join("cloudflare-policy-backups"))
                .unwrap()
                .count(),
            2
        );
        server.abort();
    }
}
