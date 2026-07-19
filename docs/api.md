# HTTP API

The browser API is versioned under `/api/v1`. JSON uses camelCase. Errors have one stable envelope:

```json
{
  "error": {
    "code": "conflict",
    "message": "start the VM before opening the desktop"
  }
}
```

Authentication uses same-origin cookies. Every non-safe authenticated request must send the current `X-WinDocker-CSRF` value returned by login/session bootstrap.

All API responses carry `Cache-Control: no-store`.

## System

| Method | Route | Purpose |
|---|---|---|
| `GET` | `/healthz` | Database, Docker, KVM, stream-network, and firewall-guard readiness |
| `GET` | `/setup` | Whether the bootstrap administrator exists and private-preview mode is active |

## Authentication

| Method | Route | Purpose |
|---|---|---|
| `POST` | `/auth/admin/login` | Administrator login |
| `POST` | `/auth/fellow/login` | Public workspace ID plus fellow username/password |
| `GET` | `/auth/session` | Resume a browser session and retrieve CSRF state |
| `POST` | `/auth/logout` | Delete the current session |

## Administrator

| Method | Route | Purpose |
|---|---|---|
| `GET/POST` | `/admin/instances` | List or enqueue creation |
| `GET/PATCH/DELETE` | `/admin/instances/:id` | Read, update, or enqueue deletion |
| `POST` | `/admin/instances/:id/lifecycle/:action` | Enqueue Start, Stop, or Restart |
| `GET/PUT` | `/admin/instances/:id/policy` | Fellow controls, snapshot quotas, and optional power-down limit |
| `GET/POST/DELETE` | `/admin/instances/:id/access` | Read, rotate, or revoke assignment |
| `GET/POST` | `/admin/instances/:id/snapshots` | List or enqueue snapshot |
| `PATCH/DELETE` | `/admin/instances/:id/snapshots/:snapshotId` | Metadata/publish policy or delete |
| `POST` | `/admin/instances/:id/snapshots/:snapshotId/restore` | Enqueue restore |
| `POST` | `/admin/instances/:id/undo-restore` | Enqueue transactional undo |
| `POST` | `/admin/instances/:id/desktop?protocol=rdp|vnc` | Exchange for a short-lived desktop URL |
| `POST` | `/admin/media` | Streaming multipart media ingestion |
| `GET` | `/admin/audit` | Read recent audit events |

Media multipart data contains a JSON `manifest` field before repeated `files` fields. Manifest kinds are `iso`, `payload-file`, or `payload-folder`. Paths must be unique safe relative paths. The server streams chunks to a partial directory, enforces count/byte limits, and atomically finalizes only a complete upload.

## Fellow

| Method | Route | Purpose |
|---|---|---|
| `GET` | `/fellow/workspace` | Assigned VM, policy, power-down deadline, visible snapshots, undo, active job |
| `POST` | `/fellow/lifecycle/:action` | Allowed Start, Stop, or Restart |
| `POST` | `/fellow/snapshots` | Enqueue a personal snapshot |
| `PATCH/DELETE` | `/fellow/snapshots/:snapshotId` | Rename/note or delete an owned snapshot |
| `POST` | `/fellow/snapshots/:snapshotId/restore` | Restore owned or published protected snapshot |
| `POST` | `/fellow/undo-restore` | Undo the latest applicable restore |
| `POST` | `/fellow/desktop` | Exchange for an RDP browser desktop URL |

There is intentionally no fellow upload route.

## Jobs

Mutating operations that can block return `202 Accepted` and a durable job record.

| Method | Route | Purpose |
|---|---|---|
| `GET` | `/jobs/:id` | Poll state and progress |
| `GET` | `/jobs-active` | Recover the caller's active job after reload |
| `POST` | `/jobs/:id/cancel` | Cooperative cancellation where safe |
| `PUT` | `/jobs/:id/restart-after` | Change snapshot post-save restart until commit |

Terminal states are `succeeded`, `failed`, `cancelled`, and `interrupted`. `integrityUncertain=true` means the controller intentionally left the VM stopped for administrator inspection.
