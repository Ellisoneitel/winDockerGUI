# Operations and recovery

## Power semantics

Start is explicit. Opening an administrator page or fellow URL never starts a VM. Stop uses a graceful Compose shutdown and keeps the Windows disk, imported media, payload, and snapshots.

Automatic power-down defaults to Never. An administrator may configure 1–10,080 minutes per VM. This is a maximum continuous-runtime limit, not an idle detector: it applies even while a fellow is active, and Restart begins a new interval. The controller derives the deadline from Docker's current container start timestamp, scans every 15 seconds, and enqueues a normal serialized Stop job when the deadline passes. The limit therefore survives controller restarts and is visible to both administrator and fellow before it takes effect.

Restart is serialized through the same per-instance job lock as snapshots and restores. A VM cannot be restarted while its disk is being archived or replaced. In dispatcher mode Restart performs a clean down/up recreation so current private networks, relays, mounts, and isolation labels are always applied.

## Snapshot save

When a running VM snapshot is requested, the UI first explains that Windows must stop and offers Cancel or Save snapshot. The default-on checkbox reads “Start the VM again when the snapshot is ready.” During compression it remains editable until the committing phase.

The snapshot engine:

1. verifies Docker state and free host storage;
2. gracefully stops a running VM;
3. creates a sparse-aware tar stream from `windows/`;
4. compresses with multithreaded Zstandard level 6 and an embedded checksum;
5. reports source bytes, archive bytes, throughput, and estimated time;
6. atomically renames the completed archive and writes metadata;
7. optionally starts the VM.

Cooperative cancellation removes a safe partial. Crash-created non-empty partials remain visible for deliberate administrator cleanup. A snapshot ID is a globally unique immutable UUID and the archive filename is derived from it; renaming changes only display metadata.

## Restore and undo

Restore verifies the stored SHA-256 digest and performs a full archive path/type safety pass before extracting. Links, special files, absolute paths, traversal, and paths outside `windows/` are rejected.

Before extraction, restore verifies that the host has room for the snapshot's recorded allocated bytes plus safety headroom. The extracted disk is staged before commit. Recovery metadata is durably written before either disk path changes; at commit, the live disk is renamed into a UUID rollback directory and the staged disk is renamed into place. Successful restore always remains stopped. The credential revision associated with the snapshot is activated so the next browser RDP session uses the Windows credential that matches that disk state.

Undo last restore atomically swaps back the applicable rollback and preserves the disk it replaced as a reverse rollback. Up to three rollback directories are retained by creation timestamp. Fellow undo is scoped to the latest restore performed through that VM's fellow workspace; administrators can undo the latest restore for the instance. Rotating the workspace link or password does not orphan personal snapshots or the current undo record.

If a failure happens during an uncertain commit phase, the job is marked for administrator review and the VM remains stopped.

## Quotas

The default fellow quota is three personal snapshots per VM. Administrators can configure 0–100 and an optional byte ceiling through the API. Protected administrator snapshots and restore rollback disks do not count against the personal quota, though all operations still enforce available-host-storage safety.

## Controller restart

Completed job records persist. Jobs found queued/running after a controller restart become interrupted and are not replayed automatically. The UI reconnects to a still-active job during normal page reloads. After an actual controller restart, inspect:

```bash
docker compose --env-file deploy/.env -f deploy/compose.yaml logs --tail=300 controller
docker ps --filter label=com.windocker.managed=true
```

Then verify VM runtime state before issuing a new operation.

Restarting only the controller leaves the network guard in place. Before stopping the entire deployment, stop all managed VMs and confirm no container with `com.windocker.role=guest` is running; the guard must remain active for every running VM.

## Backup

A restorable server backup includes:

- `control.sqlite3` and its current WAL files (or a SQLite online backup);
- the full `instances/` tree;
- the deployment `.env` master key and Guacamole key;
- the private certificate/key or replacement certificate configuration.

Stop the controller before a simple filesystem copy so database and instance metadata cannot change mid-copy. VM disk consistency still requires the relevant VM to be stopped or captured through its snapshot workflow.

## Lost secrets

- Lost fellow password: rotate the assignment.
- Lost administrator password: this release has no unauthenticated reset endpoint; use an audited offline database recovery procedure or restore backup.
- Lost server master key: encrypted Windows credentials cannot be recovered. Existing Windows disks remain, but browser automatic login must be re-enrolled with valid credentials.
- Lost Guacamole JSON key: generate a new key and update both controller and Guacamole together; active desktop sessions will disconnect.
