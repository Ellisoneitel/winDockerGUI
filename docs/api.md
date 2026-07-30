# HTTP API

The browser API is versioned under `/api/v1`. JSON request/response fields use camelCase. The API is same-origin only and is divided by hostname:

- administrator routes are available on `admin-vms.ellisoneitel.com` and the LAN administrator fallback;
- tester routes are available on `vms.ellisoneitel.com`;
- a route requested on the wrong surface returns Not found rather than crossing roles.

There is no browser media-upload or tester file-delivery endpoint.

## Outer request identity

Public requests require a valid `Cf-Access-Jwt-Assertion`. The controller verifies the Cloudflare signature, key ID, issuer, expiry, email, and the audience tag for the current hostname. It does not accept an unverified email header.

The LAN fallback accepts only configured LAN source CIDRs and exposes only the administrator surface. It does not accept tester login/workspace routes.

## Application sessions and CSRF

Successful login sets:

- `windocker_session`: random HttpOnly application session token;
- `windocker_csrf`: readable same-site token.

Every authenticated non-safe request must send:

```http
X-WinDocker-CSRF: <windocker_csrf cookie value>
```

Public Access identity remains bound to the application session. If the JWT email/subject differs from the session, the request is rejected. Every API response includes `Cache-Control: no-store`.

Errors use a stable envelope:

```json
{
  "error": {
    "code": "conflict",
    "message": "stop the VM after validating Windows before finalizing it"
  }
}
```

Common codes are `bad_request`, `unauthorized`, `forbidden`, `not_found`, `conflict`, `too_many_requests`, and `internal`.

## Public/setup routes

| Method | Route | Surface | Purpose |
|---|---|---|---|
| `GET` | `/healthz` | Either/local | Minimal `{"status":"ok"}` without infrastructure detail |
| `GET` | `/setup` | Administrator | Whether a bootstrap administrator exists and this is the server-demo surface |

Detailed health is administrator-authenticated because Docker/KVM/network/media details should not be public.

## Authentication

| Method | Route | Surface | Purpose |
|---|---|---|---|
| `POST` | `/auth/admin/login` | Administrator/local | Verified Access email plus local administrator email/password |
| `POST` | `/auth/admin/change-password` | Administrator/local | Change current password; only mutation allowed while first-change is required |
| `POST` | `/auth/fellow/login` | Tester | Public workspace ID plus workspace username/password and verified assigned email |
| `GET` | `/auth/session` | Matching | Resume session and obtain role, verified email, override flag, CSRF, expiry, and first-change state |
| `POST` | `/auth/logout` | Matching | Revoke session and expire both cookies |

Administrator login body:

```json
{"email":"admin@example.com","password":"..."}
```

Tester login body:

```json
{"publicId":"workspace-public-id","username":"tester","password":"..."}
```

The public ID normally comes from `/v/<public-id>`; it is not a credential by itself.

## Administrator: fleet and readiness

| Method | Route | Purpose |
|---|---|---|
| `GET` | `/admin/instances` | Fleet envelopes containing instance, policy, readiness, presence, auto-stop, assignment, edge-membership status, undo, and active job |
| `POST` | `/admin/instances` | Enqueue instance creation from two media catalog IDs |
| `GET` | `/admin/instances/:id` | Full instance envelope |
| `PATCH` | `/admin/instances/:id` | Update supported instance settings; dispatcher ports remain private |
| `DELETE` | `/admin/instances/:id` | Enqueue deletion; VM must be stopped |
| `POST` | `/admin/instances/:id/lifecycle/:action` | Enqueue `start`, `stop`, or `restart` |
| `POST` | `/admin/instances/:id/finalize` | Confirm guest checks, create protected baseline, detach media, mark Ready, leave stopped |
| `POST` | `/admin/instances/:id/credentials/reveal` | Reauthenticate and reveal the local Windows credential |
| `GET` | `/admin/health` | Detailed database, Docker, KVM, guard, and media status |

Create body:

```json
{
  "name": "Windows 11 test",
  "description": "Optional note",
  "isoMediaId": "sha256-derived-catalog-id",
  "packageMediaId": "sha256-derived-catalog-id",
  "diskGb": 64,
  "ramGb": 8,
  "cpuCores": 4
}
```

The server fixes Windows 11 Pro defaults, account name `winDocker`, central ISO reference, one copied `.msix`, local-only dispatcher networking, and generated Windows password. A create request cannot supply arbitrary host paths or browser content.

Readiness states are `draft`, `installing`, `preparing`, `ready`, `assigned`, and `needs-attention`. The readiness object includes `packageStaged`, `rdpVerified`, `mediaDetached`, `baselineSnapshotId`, finalization time, and any assignment override metadata.

Finalize body:

```json
{
  "acknowledgeActiveSession": false,
  "confirmWindows11Pro": true,
  "confirmPacificTime": true,
  "confirmPackagePresent": true
}
```

All three confirmations are required because the agentless Linux controller cannot safely inspect those guest settings.

Credential reveal body:

```json
{"currentPassword":"current administrator application password"}
```

The response is no-store and marked `shownOnce`; the reveal is audited.

## Administrator: media

| Method | Route | Purpose |
|---|---|---|
| `GET` | `/admin/media` | Read the current media index |
| `POST` | `/admin/media` | Rescan the configured read-only host directory |

Items have an opaque deterministic catalog ID, kind (`iso` or `package`), original filename, relative server path, bytes, SHA-256, modification time, and filename-derived version label. The controller accepts selection by ID only after re-resolving, checking metadata, and hashing the selected file again.

`POST /admin/media` has no body and does not upload, rename, or delete anything.

## Administrator: policy and assignment

| Method | Route | Purpose |
|---|---|---|
| `GET/PUT` | `/admin/instances/:id/policy` | Read/change tester capabilities, quota, clipboard, and auto-stop |
| `GET` | `/admin/instances/:id/access` | Read the current assignment without its password |
| `POST` | `/admin/instances/:id/access` | Create/rotate assignment and revoke prior tester sessions |
| `DELETE` | `/admin/instances/:id/access` | Revoke assignment and return Assigned readiness to Ready |

Policy body:

```json
{
  "fellowSnapshotQuota": 3,
  "maxSnapshotBytes": null,
  "fellowCanStart": true,
  "fellowCanStop": true,
  "fellowCanRestart": true,
  "fellowCanSnapshot": true,
  "clipboardAllowed": true,
  "clipboardDefault": false,
  "autoStopMinutes": null
}
```

`autoStopMinutes=null` means Never. A non-null value must be 1–10,080. Clipboard default is forced false when clipboard is disallowed.

Assignment body:

```json
{
  "username": "optional workspace username",
  "assignedEmail": "tester@example.com",
  "expiresAt": null,
  "overrideReason": null
}
```

`expiresAt=null` is unlimited. `overrideReason` is required when assigning outside Ready/Assigned and is audited. An override preserves the VM's real preparation state; successful later finalization changes it to Assigned if the grant remains active. The success response shows the generated password once, includes the stable URL for the newly rotated public ID, and returns `cloudflareAccessStatus`. Do not distribute it until that value becomes `synced` in manage mode.

## Administrator: snapshots

| Method | Route | Purpose |
|---|---|---|
| `GET` | `/admin/instances/:id/snapshots` | List all instance snapshots and ownership policy |
| `POST` | `/admin/instances/:id/snapshots` | Enqueue save, optionally protected/published |
| `PATCH` | `/admin/instances/:id/snapshots/:snapshotId` | Rename/note and change protection/publication where allowed |
| `DELETE` | `/admin/instances/:id/snapshots/:snapshotId` | Delete an allowed snapshot |
| `POST` | `/admin/instances/:id/snapshots/:snapshotId/restore` | Enqueue restore |
| `POST` | `/admin/instances/:id/undo-restore` | Enqueue transactional undo |

Snapshot creation body:

```json
{
  "name": "Before feature test",
  "note": "support context",
  "restartAfter": true,
  "protected": false,
  "fellowVisible": false,
  "acknowledgeActiveSession": false
}
```

The readiness baseline cannot be unprotected or deleted. Restore and undo remain stopped after success.

## Administrator: presence and desktop

| Method | Route | Purpose |
|---|---|---|
| `GET` | `/admin/instances/:id/presence` | Active 45-second presence records |
| `POST` | `/admin/instances/:id/presence` | Administrator workspace/desktop heartbeat |
| `POST` | `/admin/instances/:id/desktop?protocol=rdp\|vnc&clipboard=true\|false` | Short-lived Guacamole URL |

Heartbeat body:

```json
{"desktopConnected":false}
```

When tester presence is active, disruptive administrator routes require `acknowledgeActiveSession=true`. Lifecycle/delete/restore/undo routes receive it as a query value. Snapshot create and Finalize receive it in the JSON body.

Administrator RDP honors its requested clipboard value; tester RDP additionally enforces the per-VM administrator policy. VNC is administrator-only. Generating a desktop URL does not claim that Windows accepted the connection. The administrator explicitly confirms a successful encrypted desktop session in the finalization checklist.

## Administrator accounts and audit

| Method | Route | Purpose |
|---|---|---|
| `GET` | `/admin/admins` | List local administrator accounts |
| `POST` | `/admin/admins` | Create equal administrator and show temporary password once |
| `PATCH` | `/admin/admins/:id` | Activate/deactivate; cannot deactivate self or final active admin |
| `POST` | `/admin/admins/:id/reset-password` | Rotate to one-time password, revoke sessions, force change |
| `GET` | `/admin/cloudflare-sync` | Durable mode/status, desired counts, pinned IDs, observations, writes, backup time, and sanitized error |
| `POST` | `/admin/cloudflare-sync/test` | Verify token and safely discover/preview both policies without writing |
| `POST` | `/admin/cloudflare-sync/retry` | Mark pending and perform one immediate observe/reconcile attempt |
| `GET` | `/admin/audit?instance_id=<id>&limit=<n>` | Recent logical audit events; default 200 |

Administrator objects include `cloudflareStatus`. In Manage mode, creating/activating/deactivating an account queues both managed policies; active administrators are included in the administrator policy and in VM access for support. In Disabled mode the status is `manual`, and in Observe mode it is `observing`.

The test endpoint is always read-only. The retry endpoint writes only when the server was explicitly configured with `WINDOCKER_CF_SYNC_MODE=manage`; it remains read-only in Observe and returns a conflict in Disabled. All three endpoints require an administrator session, and both POST routes require CSRF and a completed first password change.

## Tester workspace

| Method | Route | Purpose |
|---|---|---|
| `GET` | `/fellow/workspace` | Assigned instance, readiness, allowed policy, auto-stop, visible snapshots, undo, job, presence |
| `POST` | `/fellow/lifecycle/:action` | Allowed explicit `start`, `stop`, or `restart` |
| `POST` | `/fellow/snapshots` | Enqueue personal snapshot within policy/quota |
| `PATCH` | `/fellow/snapshots/:snapshotId` | Rename/note an owned unprotected snapshot |
| `DELETE` | `/fellow/snapshots/:snapshotId` | Delete an owned unprotected snapshot |
| `POST` | `/fellow/snapshots/:snapshotId/restore` | Restore owned or published protected snapshot |
| `POST` | `/fellow/undo-restore` | Undo latest applicable workspace restore |
| `POST` | `/fellow/desktop?clipboard=true\|false` | Short-lived RDP-only Guacamole URL |
| `POST` | `/fellow/presence` | Workspace/desktop heartbeat |

Tester snapshot body uses `name`, optional `note`, and `restartAfter`. A tester cannot set protection/publication. The server returns `reference`, `canEdit`, and `canDelete` per visible snapshot.

Desktop is available only when the VM is Running. Requested clipboard is ignored/disabled when administrator policy disallows it. There are no upload, download, VNC, credential reveal, assignment, media, hardware, or administrator-account routes on this surface.

## Durable jobs

Potentially blocking mutations return `202 Accepted` with a durable job.

| Method | Route | Purpose |
|---|---|---|
| `GET` | `/jobs/:id` | Poll authorized job state/progress |
| `GET` | `/jobs-active` | Recover the caller's current active job after page reload |
| `POST` | `/jobs/:id/cancel` | Cooperative cancellation in safe phases |
| `PUT` | `/jobs/:id/restart-after` | Change snapshot post-save restart during an allowed phase |

Restart-after body:

```json
{"restartAfter":true}
```

Terminal states are `succeeded`, `failed`, `cancelled`, and `interrupted`. `integrityUncertain=true` means the controller deliberately left the VM stopped for administrator inspection. Only the relevant administrator or assigned tester scope can read/mutate a job.
