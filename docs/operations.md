# Operations and recovery

## Operating invariants

Before every deployment or upgrade:

- use the `v2.2-cloudflare-policy-sync` branch and its `deploy/.env`;
- confirm no unrelated container/network uses a `windocker-v21-demo-*` name or `172.30.21.0/24` through `172.30.26.0/24`;
- keep data and media on NVMe, never mergerfs;
- keep at least 100 GB free beyond the current operation's estimated need;
- never expose guest RDP/VNC directly;
- never run `docker compose down -v`;
- keep the network guard healthy while any managed VM runs;
- do not use the desktop application against server-managed instance directories.

The preflight script is read-only. Run it after any host, address, path, Docker-network, or `.env` change:

```bash
sudo ./deploy/preflight-server-demo.sh
```

## Power semantics

Opening an administrator page, tester workspace, or desktop link does not start a VM. Start is always explicit.

Stop requests a graceful Compose shutdown. It retains the Windows disk, copied application package, configuration, snapshots, and rollbacks. Routine stopping therefore saves progress and does not reset the VM.

Restart is a serialized down/up recreation so current relay, network, mount, and isolation configuration is applied. A lifecycle action cannot overlap a disk archive, restore, finalization, or deletion.

Automatic power-down is off by default. An administrator may configure 1–10,080 minutes as a maximum continuous runtime. It is not an inactivity timeout: it applies while a tester is active, and a Restart begins a new interval. The controller derives the deadline from the container start time, so a controller restart does not reset it.

## Presence before disruption

The UI distinguishes a recently open tester workspace from a recently opened browser desktop. Heartbeats become stale after 45 seconds.

When presence is active, administrator Stop, Restart, Delete, Snapshot, Restore, Undo, and Finalize calls must include an explicit acknowledgement. The UI should name the active email and activity type before asking. This is coordination only; if data safety matters, contact the tester even when no heartbeat appears.

## Media operations

The server media catalog is deliberately read-only from the browser. To add media:

1. Place the source files in an operator-only staging directory.
2. Verify publisher checksums/signatures where available.
3. Copy only top-level ISO and `.msix` files:

   ```bash
   sudo ./deploy/stage-media.sh /home/ellisoneitel/docs /srv/windocker-v21-demo/media
   ```

4. In the administrator Media page, choose Rescan.
5. Confirm the original filename, size, modification time, kind, and SHA-256.

The helper refuses to overwrite. To replace a file, stop using it in new provisioning, move the old central file aside through an intentional host-admin procedure, stage the replacement, then rescan. Existing instances retain their own copied package. An instance still installing Windows requires its referenced central ISO to remain at the indexed path until finalization.

Multiple `.msix` versions may coexist. Version text is a filename-derived display hint; the filename and SHA-256 are the authoritative selection details.

The browser has no media upload/delete endpoint. Testers have no file-delivery feature.

## Create and install a VM

1. Confirm the media catalog has the intended ISO and package.
2. Select New VM and set a name, optional description, disk, RAM, and processors.
3. Leave at least the fixed 100 GB host reserve. Configuring a 64 GB virtual disk does not immediately allocate 64 GB; actual host use grows with the sparse Windows disk.
4. Create the instance. The job references the ISO, copies the package once, generates the `winDocker` password, writes Compose, and leaves readiness in Installing.
5. Start the VM and use the administrator VNC installation console when RDP is not yet available.
6. Choose/verify Windows 11 Pro from a multi-edition ISO. `en-US` is configured; set the Windows time zone to Pacific Time during setup.
7. Complete Windows setup. Confirm `C:\OEM\Payload\<original-filename>` is present. Install it manually if required; WinDocker never runs an installation script.
8. Enable/verify Windows RDP and open the administrator RDP desktop. Confirm that automatic sign-in reaches the Windows desktop without a reconnect or authentication error.
9. Stop the VM, review the checklist, explicitly confirm the successful encrypted RDP session, Windows 11 Pro, Pacific Time, and the package's original filename under `C:\OEM\Payload`, then Finalize.

Finalization creates a protected baseline, rewrites the workload without provisioning ISO/OEM mounts, removes the instance ISO link, marks Ready, and leaves the VM stopped. A failure marks Needs attention; inspect the job error and instance files before retrying. Do not assign a partially finalized VM without understanding and recording an override reason.

## Windows credential handling

The Windows password is generated during creation and is not shown continuously. In the administrator instance page:

1. select Reveal Windows credentials;
2. re-enter the current administrator application password;
3. use the displayed value only for recovery/verification;
4. close the reveal panel and do not copy it into issue trackers.

The browser desktop normally signs in automatically. Opening a desktop generates a short-lived connection description; it does not disclose the password to the tester UI.

If someone changes the Windows password inside the guest without re-enrolling it, automatic desktop login will fail. For the demo, restore the protected baseline or use administrator VNC/local recovery and return the Windows account to the stored credential. A future credential-enrollment workflow should replace this limitation.

## Ready-state assignment

Create a tester assignment only after Ready:

1. enter the exact email the tester will use with Cloudflare Access;
2. leave expiration empty for unlimited demo access or set an explicit Unix expiry through the API/UI;
3. optionally customize the workspace username;
4. copy the generated URL, username, and password immediately;
5. wait for Cloudflare Access status to become Synced;
6. send credentials through a private channel separate from broad documentation.

The workspace URL is `https://vms.ellisoneitel.com/v/<public-id>`. No DNS record or Cloudflare application is created for an individual VM because every workspace is a path under the one tester hostname.

Rotation creates a new public ID and password and revokes current tester application sessions. In manage mode it also queues exact-email edge membership. Revocation denies local access immediately, queues edge removal, and returns readiness from Assigned to Ready. It does not revoke a Cloudflare Access cookie; use Cloudflare's session controls separately when incident response requires immediate outer-session invalidation. Personal snapshots remain tied to the VM's stable workspace identity.

An administrator can open a tester link with the assigned workspace credentials even when the Cloudflare email differs; the controller records the administrator override. Ordinary testers must exactly match the assigned email.

## Clipboard policy

There are two policy values:

- `clipboardAllowed`: administrator gate;
- `clipboardDefault`: initial tester choice when allowed.

For this demo, text clipboard is allowed by default at the administrator policy level but the tester checkbox defaults off. If the administrator disallows it, the tester control is hidden/disabled and future connections reject clipboard transfer. If allowed, the tester can opt in or out; the choice is applied on reconnect.

Only bidirectional text clipboard is supported. Guacamole file upload/download and drive redirection remain disabled regardless of this setting.

## Snapshot save

When a running VM snapshot is requested, the UI warns that Windows will stop and offers Cancel or Confirm. “Start the VM again after the snapshot is saved” defaults on. During compression the checkbox remains changeable until the job reaches a phase where restart policy is committed.

The engine:

1. verifies runtime state and free host storage;
2. gracefully stops a running VM;
3. streams a sparse-aware tar archive of `windows/`;
4. compresses with multithreaded Zstandard level 6 and an embedded checksum;
5. reports input bytes, archive bytes, throughput, and estimated time;
6. computes SHA-256 and atomically commits archive and metadata;
7. optionally starts the VM again.

Expected size depends on allocated data, not virtual capacity. A fresh 64 GB Windows disk commonly produces a much smaller archive, while installed applications, updates, caches, and incompressible content increase it. The UI's source-byte and compressed-byte progress is the reliable estimate for a particular machine.

Safe cancellation removes a partial file. A non-empty partial left after a crash remains for administrator inspection. Snapshot IDs are immutable and are the support reference; renaming changes display metadata only.

The default tester quota is three personal snapshots. Administrators may configure 0–100 and an optional byte cap. Protected administrator snapshots and rollback disks do not count against the personal quota, but all consume host space.

## Restore and undo

Restore first verifies the stored SHA-256 and rejects absolute paths, traversal, links, special files, or content outside the expected disk tree. It validates free space, extracts to staging, writes recovery intent, and atomically swaps the live disk into a rollback directory. A successful restore remains stopped.

The stored Windows credential revision associated with that snapshot becomes active for the next desktop session.

If the restored machine is not suitable, Undo last restore swaps back the immediately preceding disk and preserves the displaced disk as a reverse rollback. Up to three rollback disks are retained by creation time. The protected baseline is also available as an explicit previous state.

If a job reports uncertain integrity, keep the VM stopped. Review the job, live disk, staging, and rollback directories before issuing another mutation.

## Administrator management

The bootstrap account can create additional administrators by email and display name. A generated temporary password appears once. In manage mode, the active account is queued into both existing Access policies; wait for Synced before sharing the password. The new administrator must then pass Cloudflare Access and change the password on first login.

Administrators are peers. Deactivation immediately prevents local login, revokes local sessions, and queues removal from both Access policies; the database refuses to deactivate the last active administrator. Password reset generates a new temporary password, revokes that administrator's sessions, and requires a change on next login.

The Administrators page shows policy mode/state, desired counts, pinned application IDs, last observation/write/backup, and sanitized errors. **Test without writes** performs read-only discovery. **Retry now** bypasses the current backoff once. Paused structural drift must be understood and corrected; do not edit the SQLite sync record to force adoption.

For the demo, keep one bootstrap administrator plus only the smallest necessary support list.

## Controller restart and interrupted jobs

Completed job records persist. Queued or Running records found after controller startup become Interrupted and are not replayed automatically. A normal browser reload reconnects to an active job only while the same controller process still owns it.

Inspect the stack without changing VM state:

```bash
docker compose --env-file deploy/.env -f deploy/compose.yaml ps
docker compose --env-file deploy/.env -f deploy/compose.yaml logs --tail=300 controller
docker ps --filter label=com.windocker.managed=true
```

Then inspect the active VM and job before retrying. Restarting only `controller` leaves running guests and the network guard in place.

## Stop the demo stack

First stop every managed VM through the UI. Then verify no managed guest is running:

```bash
docker ps --filter label=com.windocker.role=guest
```

Only when that list is empty may the full stack be stopped:

```bash
docker compose --env-file deploy/.env -f deploy/compose.yaml down
```

Do not add `-v`; do not delete the data/media roots. The guard is part of the running-guest security boundary, so taking it down while a guest is active is an unsafe operational sequence.

## Health and diagnostics

The public endpoint intentionally reveals only `{"status":"ok"}`:

```bash
curl --insecure https://10.0.0.148:8443/api/v1/healthz
```

Authenticated administrators can view detailed database, Docker, KVM, network-guard, and media-root health in the UI/API. Host checks include:

```bash
docker inspect --format '{{.State.Health.Status}}' windocker-v21-demo-network-guard
docker network inspect windocker-v21-demo-stream
docker compose --env-file deploy/.env -f deploy/compose.yaml logs --tail=200 controller ingress cloudflared guacamole guacd network-guard
```

Do not print `deploy/.env` or inspect container environments in shared terminals because they contain the master key, Guacamole secret, and tunnel token.

## Lost-access cases

- Lost tester password or link: rotate the assignment.
- Wrong assigned email: revoke and recreate/rotate the assignment with the exact verified email.
- Lost non-final administrator password: another active administrator can issue a reset.
- Lost only administrator password: there is intentionally no public reset route. Stop and use a reviewed offline database recovery procedure; do not delete the database.
- Lost master key: existing Windows disks remain, but encrypted Windows credentials cannot be decrypted. Automatic login requires recovery/re-enrollment.
- Lost Guacamole key: generate a new 16-byte hex key and update controller and Guacamole together; current browser desktop exchanges become invalid.
- Exposed tunnel token: rotate it in Cloudflare and replace `CLOUDFLARE_TUNNEL_TOKEN`, then recreate only cloudflared.
- Exposed Access policy token: set sync mode Disabled, revoke the token in Cloudflare, reinstall a replacement in Observe mode, test discovery, and only then return to Manage.
- Cloudflare key rotation: the controller fetches the remote JWKS and supports the advertised current/previous keys; investigate outbound DNS/HTTPS if validation refresh fails.

## Backup status

Backups are intentionally disabled for this server demo. There is no backup service, schedule, destination, or administrator control. Do not represent VM snapshots as backups: the database, live disks, archives, and rollbacks all remain on the same NVMe host.

Before production use, design an encrypted off-host backup and restore process for the database, instance tree, media-selection records, master key, and deployment configuration, then test full restoration on a separate host. That future work is outside this branch.
