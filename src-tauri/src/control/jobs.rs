use super::{
    db::{ControlDb, InstancePolicy, JobRecord, Principal, RestoreRecord, SnapshotRecord},
    network,
    vault::SecretVault,
};
use crate::{
    docker, engine,
    error::AppError,
    models::{
        CreateInstanceRequest, CreateSnapshotRequest, RestoreSnapshotRequest, RuntimeState,
        SnapshotOwner,
    },
    snapshots, storage,
};
use chrono::Utc;
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    path::PathBuf,
    sync::{Arc, Mutex},
};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct JobActor {
    pub kind: String,
    pub id: String,
}

impl From<&Principal> for JobActor {
    fn from(value: &Principal) -> Self {
        Self {
            kind: value.role.as_str().to_string(),
            id: value.principal_id.clone(),
        }
    }
}

#[derive(Clone)]
pub struct JobManager {
    db: ControlDb,
    root: PathBuf,
    vault: SecretVault,
    require_network_guard: bool,
    instance_locks: Arc<Mutex<HashMap<String, Arc<Mutex<()>>>>>,
    library_lock: Arc<Mutex<()>>,
    cancellations: Arc<Mutex<HashMap<String, snapshots::CancellationToken>>>,
}

impl JobManager {
    pub fn new(
        db: ControlDb,
        root: PathBuf,
        vault: SecretVault,
        require_network_guard: bool,
    ) -> Self {
        Self {
            db,
            root,
            vault,
            require_network_guard,
            instance_locks: Arc::new(Mutex::new(HashMap::new())),
            library_lock: Arc::new(Mutex::new(())),
            cancellations: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn enqueue_lifecycle(
        &self,
        actor: JobActor,
        instance_id: String,
        action: String,
    ) -> Result<JobRecord, String> {
        if !matches!(action.as_str(), "start" | "stop" | "restart") {
            return Err("unsupported lifecycle action".into());
        }
        let job = self.new_job(
            &action,
            Some(&instance_id),
            &actor,
            false,
            false,
            &format!("{action} queued"),
        )?;
        let manager = self.clone();
        let failure_manager = manager.clone();
        let job_id = job.id.clone();
        tokio::spawn(async move {
            let run_id = job_id.clone();
            let task = tokio::task::spawn_blocking(move || {
                manager.run_instance_job(&run_id, &instance_id, |manager| {
                    if matches!(action.as_str(), "start" | "restart") {
                        network::require_ready(manager.require_network_guard)?;
                    }
                    manager.progress(
                        &run_id,
                        &format!("{action}ing"),
                        0,
                        0,
                        &format!("{} Windows", title_case(&action)),
                        false,
                        0,
                        0,
                        None,
                    )?;
                    let result = engine::lifecycle(&manager.root, &instance_id, &action, true)
                        .map_err(|error| error.to_string())?;
                    manager.audit(
                        &actor,
                        Some(&instance_id),
                        &format!("instance.{action}"),
                        "success",
                        &format!(
                            "VM lifecycle action completed with state {:?}",
                            result.state
                        ),
                    )?;
                    serde_json::to_value(result).map_err(|error| error.to_string())
                });
            })
            .await;
            if let Err(error) = task {
                let _ = failure_manager.fail(
                    &job_id,
                    &format!("background worker failed: {error}"),
                    true,
                    false,
                );
            }
        });
        Ok(job)
    }

    pub fn enqueue_create_instance(
        &self,
        actor: JobActor,
        request: CreateInstanceRequest,
    ) -> Result<JobRecord, String> {
        let job = self.new_job(
            "create-instance",
            None,
            &actor,
            false,
            false,
            "instance import queued",
        )?;
        let manager = self.clone();
        let failure_manager = manager.clone();
        let job_id = job.id.clone();
        tokio::spawn(async move {
            let run_job_id = job_id.clone();
            let task = tokio::task::spawn_blocking(move || {
                let _lock = manager
                    .library_lock
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner());
                manager.mark_running(&run_job_id, "importing", "Importing installation media")?;
                let windows_password = request.windows_password.clone();
                let result = engine::create_instance(&manager.root, request, true, |update| {
                    let _ = manager.progress(
                        &run_job_id,
                        &update.phase,
                        update.current,
                        update.total,
                        &update.message,
                        false,
                        0,
                        0,
                        None,
                    );
                });
                match result {
                    Ok(instance) => {
                        let revision = manager.vault.create_revision(
                            &instance.config.id,
                            &instance.config.username,
                            &windows_password,
                            true,
                        )?;
                        manager.db.ensure_policy(&instance.config.id)?;
                        manager.db.update_readiness(
                            &instance.config.id,
                            "installing",
                            instance.config.payload.kind == crate::models::PayloadKind::File,
                            false,
                            false,
                            None,
                        )?;
                        manager.audit(
                            &actor,
                            Some(&instance.config.id),
                            "instance.create",
                            "success",
                            "instance imported and enrolled",
                        )?;
                        manager.succeed(
                            &run_job_id,
                            json!({ "instance": instance, "credentialRevision": revision }),
                        )
                    }
                    Err(error) => manager.fail(&run_job_id, &error.to_string(), false, false),
                }
            })
            .await;
            match task {
                Ok(Ok(())) => {}
                Ok(Err(error)) => {
                    let _ = failure_manager.fail(&job_id, &error, false, false);
                }
                Err(error) => {
                    let _ = failure_manager.fail(
                        &job_id,
                        &format!("background worker failed: {error}"),
                        true,
                        false,
                    );
                }
            }
        });
        Ok(job)
    }

    pub fn enqueue_delete_instance(
        &self,
        actor: JobActor,
        instance_id: String,
    ) -> Result<JobRecord, String> {
        let job = self.new_job(
            "delete-instance",
            Some(&instance_id),
            &actor,
            false,
            false,
            "delete queued",
        )?;
        let manager = self.clone();
        let failure_manager = manager.clone();
        let job_id = job.id.clone();
        tokio::spawn(async move {
            let run_id = job_id.clone();
            let task = tokio::task::spawn_blocking(move || {
                manager.run_instance_job(&run_id, &instance_id, |manager| {
                    manager.progress(
                        &run_id,
                        "deleting",
                        0,
                        0,
                        "Permanently deleting instance files",
                        false,
                        0,
                        0,
                        None,
                    )?;
                    engine::delete_instance(&manager.root, &instance_id)
                        .map_err(|error| error.to_string())?;
                    manager.db.delete_instance_state(&instance_id)?;
                    manager.audit(
                        &actor,
                        Some(&instance_id),
                        "instance.delete",
                        "success",
                        "instance and control-plane state deleted",
                    )?;
                    Ok(json!({ "deleted": true }))
                });
            })
            .await;
            if let Err(error) = task {
                let _ = failure_manager.fail(
                    &job_id,
                    &format!("background worker failed: {error}"),
                    true,
                    false,
                );
            }
        });
        Ok(job)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn enqueue_snapshot(
        &self,
        actor: JobActor,
        instance_id: String,
        name: String,
        note: String,
        restart_after: bool,
        owner: SnapshotOwner,
        protected: bool,
        fellow_visible: bool,
    ) -> Result<JobRecord, String> {
        let job = self.new_job(
            "snapshot",
            Some(&instance_id),
            &actor,
            restart_after,
            true,
            "snapshot queued",
        )?;
        let token = snapshots::CancellationToken::default();
        self.cancellations
            .lock()
            .unwrap()
            .insert(job.id.clone(), token.clone());
        let manager = self.clone();
        let failure_manager = manager.clone();
        let job_id = job.id.clone();
        tokio::spawn(async move {
            let run_id = job_id.clone();
            let task = tokio::task::spawn_blocking(move || {
                manager.run_instance_job(&run_id, &instance_id, |manager| {
                    let path = storage::instance_path(&manager.root, &instance_id).map_err(|error| error.to_string())?;
                    let _file_lock = storage::lock_instance(&path).map_err(|error| error.to_string())?;
                    let config = storage::read_instance(&path).map_err(|error| error.to_string())?;
                    let policy = manager.db.ensure_policy(&instance_id)?;
                    if owner == SnapshotOwner::Fellow {
                        manager.enforce_snapshot_quota(&path, &policy)?;
                    }
                    let active_credential = manager.vault.import_instance_if_needed(&manager.root, &instance_id)?;
                    let (initial_state, _) = docker::runtime_state(&path, &config);
                    let was_running = matches!(initial_state, RuntimeState::Running | RuntimeState::Paused);
                    let request = CreateSnapshotRequest { instance_id: instance_id.clone(), name, note, restart_after: false };
                    let result = snapshots::create(&path, &config, &request, &token, |update| {
                        let _ = manager.progress(&run_id, update.phase, update.current, update.total, &update.message, update.cancellable, update.output_bytes, update.bytes_per_second, update.eta_seconds);
                    });
                    let desired_restart = manager.db.job(&run_id)?.is_some_and(|value| value.restart_after);
                    let final_result = match result {
                        Ok(snapshot) => {
                            let snapshot = snapshots::update_metadata(&path, &snapshot.id, owner, protected, fellow_visible, &actor.id, Some(active_credential.clone())).map_err(|error| error.to_string())?;
                            let owner_id = if owner == SnapshotOwner::Fellow {
                                instance_id.clone()
                            } else {
                                actor.id.clone()
                            };
                            manager.db.upsert_snapshot(&SnapshotRecord { snapshot_id: snapshot.id.clone(), instance_id: instance_id.clone(), owner_kind: actor.kind.clone(), owner_id, protected, fellow_visible, credential_revision: Some(active_credential), created_at: snapshot.created_at.clone() })?;
                            manager.audit(&actor, Some(&instance_id), "snapshot.create", "success", &format!("snapshot {} created", snapshot.id))?;
                            Ok(serde_json::to_value(snapshot).map_err(|error| error.to_string())?)
                        }
                        Err(AppError::Cancelled) => Err("__cancelled__".into()),
                        Err(error) => Err(error.to_string()),
                    };
                    if was_running && desired_restart {
                        manager.progress(&run_id, "restarting", 0, 0, "Starting the VM again", false, 0, 0, None)?;
                        if let Err(error) = network::require_ready(manager.require_network_guard)
                            .and_then(|_| engine::lifecycle(&manager.root, &instance_id, "start", true).map(|_| ()).map_err(|value| value.to_string()))
                        {
                            return Err(match final_result {
                                Ok(_) => format!("snapshot was saved, but the VM could not restart: {error}"),
                                Err(snapshot_error) => format!("snapshot failed ({snapshot_error}); the VM also could not restart ({error})"),
                            });
                        }
                    }
                    final_result
                });
                manager.cancellations.lock().unwrap().remove(&run_id);
            }).await;
            if let Err(error) = task {
                let _ = failure_manager.fail(
                    &job_id,
                    &format!("background worker failed: {error}"),
                    true,
                    false,
                );
            }
        });
        Ok(job)
    }

    pub fn enqueue_finalize(
        &self,
        actor: JobActor,
        instance_id: String,
    ) -> Result<JobRecord, String> {
        let job = self.new_job(
            "finalize-instance",
            Some(&instance_id),
            &actor,
            false,
            true,
            "VM finalization queued",
        )?;
        let token = snapshots::CancellationToken::default();
        self.cancellations
            .lock()
            .unwrap()
            .insert(job.id.clone(), token.clone());
        let manager = self.clone();
        let failure_manager = manager.clone();
        let job_id = job.id.clone();
        tokio::spawn(async move {
            let run_id = job_id.clone();
            let task = tokio::task::spawn_blocking(move || {
                manager.run_instance_job(&run_id, &instance_id, |manager| {
                    let path = storage::instance_path(&manager.root, &instance_id)
                        .map_err(|error| error.to_string())?;
                    let _file_lock = storage::lock_instance(&path).map_err(|error| error.to_string())?;
                    let config = storage::read_instance(&path).map_err(|error| error.to_string())?;
                    let active_credential = manager
                        .vault
                        .import_instance_if_needed(&manager.root, &instance_id)?;
                    let readiness = manager.db.ensure_readiness(&instance_id, true)?;
                    let existing_snapshots = snapshots::list(&path)
                        .map_err(|error| error.to_string())?;
                    let reusable_baseline = if let Some(baseline_id) =
                        readiness.baseline_snapshot_id.as_deref()
                    {
                        if let Some(snapshot) = existing_snapshots
                            .iter()
                            .find(|snapshot| snapshot.id == baseline_id && snapshot.protected)
                            .cloned()
                        {
                            manager
                                .db
                                .snapshot_record(&snapshot.id)?
                                .filter(|record| {
                                    record.instance_id == instance_id && record.protected
                                })
                                .map(|_| snapshot)
                        } else {
                            None
                        }
                    } else {
                        None
                    };
                    let snapshot = if let Some(snapshot) = reusable_baseline {
                        manager.progress(
                            &run_id,
                            "recovering-finalization",
                            0,
                            0,
                            "Reusing the existing protected readiness baseline",
                            false,
                            snapshot.archive_bytes,
                            0,
                            None,
                        )?;
                        snapshot
                    } else {
                        let request = CreateSnapshotRequest {
                            instance_id: instance_id.clone(),
                            name: "Protected baseline".into(),
                            note: "Validated Windows installation before fellow assignment".into(),
                            restart_after: false,
                        };
                        let snapshot = snapshots::create(
                            &path,
                            &config,
                            &request,
                            &token,
                            |update| {
                                let _ = manager.progress(
                                    &run_id,
                                    update.phase,
                                    update.current,
                                    update.total,
                                    &update.message,
                                    update.cancellable,
                                    update.output_bytes,
                                    update.bytes_per_second,
                                    update.eta_seconds,
                                );
                            },
                        )
                        .map_err(|error| match error {
                            AppError::Cancelled => "__cancelled__".into(),
                            other => other.to_string(),
                        })?;
                        let snapshot = snapshots::update_metadata(
                            &path,
                            &snapshot.id,
                            SnapshotOwner::Admin,
                            true,
                            false,
                            &actor.id,
                            Some(active_credential.clone()),
                        )
                        .map_err(|error| error.to_string())?;
                        manager.db.upsert_snapshot(&SnapshotRecord {
                            snapshot_id: snapshot.id.clone(),
                            instance_id: instance_id.clone(),
                            owner_kind: "admin".into(),
                            owner_id: actor.id.clone(),
                            protected: true,
                            fellow_visible: false,
                            credential_revision: Some(active_credential),
                            created_at: snapshot.created_at.clone(),
                        })?;
                        snapshot
                    };
                    manager.db.update_readiness(
                        &instance_id,
                        "preparing",
                        true,
                        true,
                        false,
                        Some(&snapshot.id),
                    )?;
                    drop(_file_lock);
                    manager.progress(
                        &run_id,
                        "detaching-media",
                        0,
                        0,
                        "Removing installation media and the one-time package mount",
                        false,
                        snapshot.archive_bytes,
                        0,
                        None,
                    )?;
                    let finalized = engine::finalize_provisioning(&manager.root, &instance_id)
                        .map_err(|error| error.to_string())?;
                    let final_state = if manager
                        .db
                        .access_grant_for_instance(&instance_id)?
                        .is_some_and(|grant| grant.enabled)
                    {
                        "assigned"
                    } else {
                        "ready"
                    };
                    manager.db.update_readiness(
                        &instance_id,
                        final_state,
                        true,
                        true,
                        true,
                        Some(&snapshot.id),
                    )?;
                    manager.audit(
                        &actor,
                        Some(&instance_id),
                        "instance.finalize",
                        "success",
                        &format!("protected baseline {} ready; provisioning media detached", snapshot.id),
                    )?;
                    Ok(json!({ "instance": finalized, "baselineSnapshot": snapshot, "leftStopped": true }))
                });
                if manager
                    .db
                    .job(&run_id)?
                    .is_some_and(|job| job.status != "succeeded")
                {
                    if let Ok(readiness) = manager.db.ensure_readiness(&instance_id, true) {
                        let _ = manager.db.update_readiness(
                            &instance_id,
                            "needs-attention",
                            readiness.package_staged,
                            readiness.rdp_verified,
                            readiness.media_detached,
                            readiness.baseline_snapshot_id.as_deref(),
                        );
                    }
                }
                manager.cancellations.lock().unwrap().remove(&run_id);
                Ok::<(), String>(())
            })
            .await;
            if let Err(error) = task {
                let _ = failure_manager.fail(
                    &job_id,
                    &format!("background worker failed: {error}"),
                    true,
                    false,
                );
            }
        });
        Ok(job)
    }

    pub fn enqueue_restore(
        &self,
        actor: JobActor,
        instance_id: String,
        snapshot_id: String,
    ) -> Result<JobRecord, String> {
        let job = self.new_job(
            "restore",
            Some(&instance_id),
            &actor,
            false,
            true,
            "restore queued",
        )?;
        let token = snapshots::CancellationToken::default();
        self.cancellations
            .lock()
            .unwrap()
            .insert(job.id.clone(), token.clone());
        let manager = self.clone();
        let failure_manager = manager.clone();
        let job_id = job.id.clone();
        tokio::spawn(async move {
            let run_id = job_id.clone();
            let task = tokio::task::spawn_blocking(move || {
                manager.run_instance_job(&run_id, &instance_id, |manager| {
                    let path = storage::instance_path(&manager.root, &instance_id).map_err(|error| error.to_string())?;
                    let _file_lock = storage::lock_instance(&path).map_err(|error| error.to_string())?;
                    let config = storage::read_instance(&path).map_err(|error| error.to_string())?;
                    let record = manager.db.snapshot_record(&snapshot_id)?.ok_or_else(|| "snapshot is not indexed by the control plane".to_string())?;
                    let current_credential = manager.vault.import_instance_if_needed(&manager.root, &instance_id)?;
                    let request = RestoreSnapshotRequest { instance_id: instance_id.clone(), snapshot_id: snapshot_id.clone(), restart_after: false };
                    let result = snapshots::restore_preserving_rollback(&path, &config, &request, Some(current_credential.clone()), &actor.id, &token, |update| {
                        let _ = manager.progress(&run_id, update.phase, update.current, update.total, &update.message, update.cancellable, update.output_bytes, update.bytes_per_second, update.eta_seconds);
                    });
                    match result {
                        Ok(rollback) => {
                            let restore = RestoreRecord { id: Uuid::new_v4().to_string(), instance_id: instance_id.clone(), rollback_id: rollback.id.clone(), actor_kind: actor.kind.clone(), actor_id: actor.id.clone(), source_snapshot_id: snapshot_id.clone(), previous_credential_revision: rollback.credential_revision.clone(), used: false, created_at: Utc::now().to_rfc3339() };
                            if let Err(error) = manager.db.insert_restore_record(&restore) {
                                manager.set_integrity_uncertain(&run_id)?;
                                return Err(format!("disk was restored and left stopped, but its undo record could not be indexed: {error}"));
                            }
                            if let Some(revision) = record.credential_revision.as_deref() {
                                manager.vault.activate_and_materialize(&manager.root, &instance_id, revision)?;
                            }
                            manager.audit(&actor, Some(&instance_id), "snapshot.restore", "success", &format!("restored {snapshot_id}; rollback {} retained", rollback.id))?;
                            Ok(json!({ "restoredSnapshotId": snapshot_id, "rollback": rollback, "leftStopped": true }))
                        }
                        Err(AppError::Cancelled) => Err("__cancelled__".into()),
                        Err(error) => {
                            let uncertain = manager.db.job(&run_id)?.is_some_and(|value| value.phase == "committing");
                            if uncertain {
                                manager.set_integrity_uncertain(&run_id)?;
                            }
                            Err(error.to_string())
                        }
                    }
                });
                manager.cancellations.lock().unwrap().remove(&run_id);
            }).await;
            if let Err(error) = task {
                let _ = failure_manager.fail(
                    &job_id,
                    &format!("background worker failed: {error}"),
                    true,
                    false,
                );
            }
        });
        Ok(job)
    }

    pub fn enqueue_undo(&self, actor: JobActor, instance_id: String) -> Result<JobRecord, String> {
        let restore = self
            .db
            .latest_undo(&instance_id, &actor.kind, &actor.id)?
            .ok_or_else(|| "there is no applicable restore to undo".to_string())?;
        let job = self.new_job(
            "undo-restore",
            Some(&instance_id),
            &actor,
            false,
            false,
            "undo queued",
        )?;
        let manager = self.clone();
        let failure_manager = manager.clone();
        let job_id = job.id.clone();
        tokio::spawn(async move {
            let run_id = job_id.clone();
            let task = tokio::task::spawn_blocking(move || {
                manager.run_instance_job(&run_id, &instance_id, |manager| {
                    let path = storage::instance_path(&manager.root, &instance_id).map_err(|error| error.to_string())?;
                    let _file_lock = storage::lock_instance(&path).map_err(|error| error.to_string())?;
                    let config = storage::read_instance(&path).map_err(|error| error.to_string())?;
                    let current_credential = manager.vault.import_instance_if_needed(&manager.root, &instance_id)?;
                    let reverse = snapshots::undo_restore(&path, &config, &restore.rollback_id, Some(current_credential), &actor.id, |update| {
                        let _ = manager.progress(&run_id, update.phase, update.current, update.total, &update.message, false, update.output_bytes, update.bytes_per_second, update.eta_seconds);
                    }).map_err(|error| error.to_string())?;
                    manager.db.mark_undo_used(&restore.id)?;
                    manager.db.insert_restore_record(&RestoreRecord { id: Uuid::new_v4().to_string(), instance_id: instance_id.clone(), rollback_id: reverse.id.clone(), actor_kind: actor.kind.clone(), actor_id: actor.id.clone(), source_snapshot_id: restore.source_snapshot_id.clone(), previous_credential_revision: reverse.credential_revision.clone(), used: false, created_at: Utc::now().to_rfc3339() })?;
                    if let Some(revision) = restore.previous_credential_revision.as_deref() {
                        manager.vault.activate_and_materialize(&manager.root, &instance_id, revision)?;
                    }
                    manager.audit(&actor, Some(&instance_id), "snapshot.undo", "success", &format!("rollback {} restored", restore.rollback_id))?;
                    Ok(json!({ "undone": true, "leftStopped": true, "reverseRollbackId": reverse.id }))
                });
            }).await;
            if let Err(error) = task {
                let _ = failure_manager.fail(
                    &job_id,
                    &format!("background worker failed: {error}"),
                    true,
                    false,
                );
            }
        });
        Ok(job)
    }

    pub fn cancel(&self, job_id: &str) -> Result<(), String> {
        let token = self
            .cancellations
            .lock()
            .unwrap()
            .get(job_id)
            .cloned()
            .ok_or_else(|| "this job has finished or is not cancellable".to_string())?;
        token.cancel();
        if let Some(mut job) = self.db.job(job_id)? {
            job.message = "Cancellation requested; finishing the current safe chunk".into();
            self.db.update_job(&job)?;
        }
        Ok(())
    }

    pub fn set_restart_after(&self, job_id: &str, value: bool) -> Result<(), String> {
        self.db.set_job_restart_after(job_id, value)
    }

    pub fn try_with_instance_lock<T, F>(&self, instance_id: &str, operation: F) -> Result<T, String>
    where
        F: FnOnce() -> T,
    {
        if self.db.active_job_for_instance_any(instance_id)?.is_some() {
            return Err("another operation is already active for this VM".into());
        }
        let lock = self.instance_lock(instance_id);
        let _guard = lock
            .try_lock()
            .map_err(|_| "another operation is already active for this VM".to_string())?;
        Ok(operation())
    }

    fn new_job(
        &self,
        kind: &str,
        instance_id: Option<&str>,
        actor: &JobActor,
        restart_after: bool,
        cancellable: bool,
        message: &str,
    ) -> Result<JobRecord, String> {
        let job = JobRecord {
            id: Uuid::new_v4().to_string(),
            kind: kind.into(),
            instance_id: instance_id.map(str::to_string),
            actor_kind: actor.kind.clone(),
            actor_id: actor.id.clone(),
            status: "queued".into(),
            phase: "queued".into(),
            current: 0,
            total: 0,
            output_bytes: 0,
            bytes_per_second: 0,
            eta_seconds: None,
            message: message.into(),
            restart_after,
            cancellable,
            integrity_uncertain: false,
            error: None,
            result: None,
            created_at: Utc::now().to_rfc3339(),
            started_at: None,
            finished_at: None,
        };
        self.db.insert_job(&job)?;
        Ok(job)
    }

    fn run_instance_job<F>(&self, job_id: &str, instance_id: &str, operation: F)
    where
        F: FnOnce(&Self) -> Result<Value, String>,
    {
        let lock = self.instance_lock(instance_id);
        let _guard = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Err(error) = self.mark_running(job_id, "running", "Operation started") {
            let _ = self.fail(job_id, &error, false, false);
            return;
        }
        match operation(self) {
            Ok(value) => {
                let _ = self.succeed(job_id, value);
            }
            Err(error) if error == "__cancelled__" => {
                let _ = self.fail(job_id, "operation cancelled", false, true);
            }
            Err(error) => {
                let uncertain = self
                    .db
                    .job(job_id)
                    .ok()
                    .flatten()
                    .is_some_and(|job| job.integrity_uncertain);
                let _ = self.fail(job_id, &error, uncertain, false);
            }
        }
    }

    fn instance_lock(&self, instance_id: &str) -> Arc<Mutex<()>> {
        self.instance_locks
            .lock()
            .unwrap()
            .entry(instance_id.to_string())
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    fn mark_running(&self, job_id: &str, phase: &str, message: &str) -> Result<(), String> {
        let mut job = self
            .db
            .job(job_id)?
            .ok_or_else(|| "job not found".to_string())?;
        job.status = "running".into();
        job.phase = phase.into();
        job.message = message.into();
        job.started_at = Some(Utc::now().to_rfc3339());
        self.db.update_job(&job)
    }

    #[allow(clippy::too_many_arguments)]
    fn progress(
        &self,
        job_id: &str,
        phase: &str,
        current: u64,
        total: u64,
        message: &str,
        cancellable: bool,
        output_bytes: u64,
        bytes_per_second: u64,
        eta_seconds: Option<u64>,
    ) -> Result<(), String> {
        let mut job = self
            .db
            .job(job_id)?
            .ok_or_else(|| "job not found".to_string())?;
        job.status = "running".into();
        job.phase = phase.into();
        job.current = current;
        job.total = total;
        job.message = message.into();
        job.cancellable = cancellable;
        job.output_bytes = output_bytes;
        job.bytes_per_second = bytes_per_second;
        job.eta_seconds = eta_seconds;
        self.db.update_job(&job)
    }

    fn set_integrity_uncertain(&self, job_id: &str) -> Result<(), String> {
        let mut job = self
            .db
            .job(job_id)?
            .ok_or_else(|| "job not found".to_string())?;
        job.integrity_uncertain = true;
        job.cancellable = false;
        self.db.update_job(&job)
    }

    fn succeed(&self, job_id: &str, value: Value) -> Result<(), String> {
        let mut job = self
            .db
            .job(job_id)?
            .ok_or_else(|| "job not found".to_string())?;
        job.status = "succeeded".into();
        job.phase = "complete".into();
        job.message = "Operation completed".into();
        job.cancellable = false;
        job.result = Some(value);
        job.finished_at = Some(Utc::now().to_rfc3339());
        self.db.update_job(&job)
    }

    fn fail(
        &self,
        job_id: &str,
        error: &str,
        integrity_uncertain: bool,
        cancelled: bool,
    ) -> Result<(), String> {
        let mut job = self
            .db
            .job(job_id)?
            .ok_or_else(|| "job not found".to_string())?;
        job.status = if cancelled { "cancelled" } else { "failed" }.into();
        job.phase = if cancelled { "cancelled" } else { "failed" }.into();
        job.message = if cancelled {
            "Operation cancelled"
        } else {
            "Operation failed"
        }
        .into();
        job.cancellable = false;
        job.integrity_uncertain = integrity_uncertain;
        job.error = Some(error.into());
        job.finished_at = Some(Utc::now().to_rfc3339());
        self.db.update_job(&job)?;
        let _ = self.db.audit(
            &job.actor_kind,
            &job.actor_id,
            job.instance_id.as_deref(),
            &format!("job.{}", job.kind),
            if cancelled { "cancelled" } else { "failed" },
            error,
            None,
        );
        Ok(())
    }

    fn enforce_snapshot_quota(
        &self,
        path: &std::path::Path,
        policy: &InstancePolicy,
    ) -> Result<(), String> {
        let records = self.db.snapshot_records_for_instance(&policy.instance_id)?;
        // Private single-server mode has one fellow workspace per VM. Treat its
        // snapshots as VM-owned so rotating the workspace secret never orphans them.
        let owned = records
            .iter()
            .filter(|record| record.owner_kind == "fellow")
            .collect::<Vec<_>>();
        if owned.len() >= policy.fellow_snapshot_quota as usize {
            return Err(format!(
                "fellow snapshot quota reached ({})",
                policy.fellow_snapshot_quota
            ));
        }
        if let Some(max_bytes) = policy.max_snapshot_bytes {
            let metadata = snapshots::list(path).map_err(|error| error.to_string())?;
            let total = metadata
                .iter()
                .filter(|snapshot| owned.iter().any(|record| record.snapshot_id == snapshot.id))
                .map(|snapshot| snapshot.archive_bytes)
                .sum::<u64>();
            let projected =
                total.saturating_add(storage::allocated_directory_size(&path.join("windows")));
            if projected > max_bytes {
                return Err("fellow snapshot storage limit has been reached".into());
            }
        }
        Ok(())
    }

    fn audit(
        &self,
        actor: &JobActor,
        instance_id: Option<&str>,
        action: &str,
        outcome: &str,
        detail: &str,
    ) -> Result<(), String> {
        self.db.audit(
            &actor.kind,
            &actor.id,
            instance_id,
            action,
            outcome,
            detail,
            None,
        )
    }
}

fn title_case(value: &str) -> String {
    let mut chars = value.chars();
    chars
        .next()
        .map(|first| first.to_uppercase().collect::<String>() + chars.as_str())
        .unwrap_or_default()
}
