# Architecture

## Product boundary

WinDocker is a dispatcher and configuration service, not a replacement hypervisor. It creates one Dockur Windows workload per managed instance, retains all instance-owned media and disks under a fixed data root, and exposes two deliberately different browser surfaces:

- administrators manage every VM, import media, publish baselines, rotate access, and review audit history;
- fellows see only one assigned VM and a constrained control panel.

The browser route is selected by the URL. `/` is the administrator console; `/v/<public-id>` is a fellow workspace. The public ID is not a credential by itself.

## Components

```text
Browser
  |
  | HTTPS :443
  v
Traefik ingress
  |--------------------------|
  v                          v
WinDocker controller         Guacamole web application
  |                             |
  | Docker socket               v
  |                          guacd
  |                             |
  v                             | private stream network
Per-VM Compose project          v
  Windows guest <-- private --> RDP/VNC relay
       |
       v
 public internet through guarded Docker bridge
```

The controller owns configuration, authentication, authorization, durable jobs, encrypted Windows credentials, snapshot policy, and audit records. Guacamole owns only the short-lived browser tunnel. It receives a signed and encrypted connection description and never stores a long-lived fellow account.

## Durable state

The host and controller use the same absolute `WINDOCKER_DATA_ROOT` path. This invariant matters because the controller asks the host Docker daemon to mount instance directories; container-only paths would not exist from the daemon's perspective.

```text
/var/lib/windocker/
  control.sqlite3          control-plane database
  inbox/                   staged administrator uploads
  instances/
    <instance-uuid>/
      instance.json
      compose.yaml
      credentials.env      restricted runtime materialization
      media/windows.iso
      oem/Payload/
      windows/             live Windows disk
      snapshots/           immutable archives + mutable metadata
      rollbacks/           up to three transactional prior disks
      logs/
```

SQLite uses WAL mode, foreign-key checks, a busy timeout, and full synchronous commits. Jobs transition through queued, running, and terminal states. On controller restart, queued/running records become `interrupted`; potentially destructive work is never blindly replayed.

## VM lifecycle

Visiting a URL performs no lifecycle action. Start, graceful Stop, and Restart are explicit job requests. Each VM has one admitted active job, one in-process operation lock, and an on-disk instance lock, preventing concurrent lifecycle and snapshot mutations. Media imports additionally use a library-wide lock.

The optional automatic power-down policy is a continuous-runtime ceiling rather than inferred user idleness. A monitor derives its durable deadline from the running container's start timestamp and enqueues the same serialized Stop job used by people. The default is no limit.

Dispatcher Compose files do not publish RDP, VNC, or the installation console to host interfaces. Each VM has a private bridge and two reduced-capability TCP relays. Only the relay containers join the shared internal streaming network.

Network isolation is continuously health-gated. Start and Restart fail when the host guard is unavailable; a separate three-second monitor serializes a Stop job for each running VM if that guard later becomes unhealthy.

## Snapshot state machine

```text
requested
  -> clean guest stop (when running)
  -> sparse-aware tar stream
  -> Zstandard compression + checksum + progress
  -> atomic archive commit
  -> optional explicit restart
```

Successful restore is deliberately different:

```text
requested -> stop -> verify hash and archive paths -> extract to staging
          -> rename current disk to rollback -> atomic replacement
          -> credential revision activation -> remain stopped
```

Undo performs another atomic swap and preserves the disk being replaced as a reverse rollback. Rollbacks do not count against fellow snapshot quotas.

## Compatibility path

Core storage, Docker, and snapshot modules are shared. The Tauri desktop commands remain available, while the server feature adds Axum, SQLite, browser authentication, job orchestration, and the Guacamole broker. This keeps the existing local workflow operational during the server migration.
