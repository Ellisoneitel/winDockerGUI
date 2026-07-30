# Architecture and state model

## Product boundary

WinDocker GUI is a dispatcher and configuration service around one Linux Docker/KVM host. It is not a new hypervisor. Each managed Windows VM remains a dedicated dockur/windows workload with an owned disk directory and Compose project.

The deployment has two browser surfaces:

- `admin-vms.ellisoneitel.com` is the fleet and provisioning console;
- `vms.ellisoneitel.com/v/<public-id>` is a single-VM tester control panel.

The public ID routes to a workspace but is not sufficient for access. Cloudflare Access must verify the browser email, the application must match it to the VM assignment, and the user must enter that workspace's username and password. An active application administrator may use a tester workspace as an audited override.

## Request and desktop paths

```text
Internet browser
    |
    | HTTPS, Cloudflare Access email authentication
    v
Cloudflare edge
    |
    | one remotely managed tunnel; no inbound public port
    v
cloudflared --> Traefik :8080
                    |
                    +--> controller web/API
                    |
                    +--> Guacamole web application
                               |
                               v
                             guacd
                               |
                               | RDP/VNC on internal stream network
                               v
                         per-VM TCP relay
                               |
                               v
                          Windows guest

LAN administrator --> https://10.0.0.148:8443 --> Traefik
```

Cloudflare terminates public TLS and sends the Access JWT to the origin. Traefik routes only the two configured public hostnames, plus the single local administrator fallback. The controller validates the Access JWT again rather than trusting forwarded email headers.

The browser desktop is RDP through Apache Guacamole. The controller creates a signed and encrypted, 60-second connection description containing the Windows account and a relay endpoint. Guacamole has no durable tester accounts or database. VNC exists only for administrator installation/recovery; fellows receive RDP only.

## Control components

| Component | Responsibility | Network reachability |
|---|---|---|
| `controller` | Identity binding, authorization, media catalog, VM config, jobs, readiness, credentials, snapshots, presence, audit, optional Access-policy reconciliation | Internal control network, filtered Docker API, Cloudflare JWKS/API egress |
| `ingress` | Hostname routing, local fallback TLS, WebSocket proxying | Tunnel edge, local `10.0.0.148:8443`, read-only Docker discovery proxy |
| `cloudflared` | Outbound tunnel to Cloudflare | Edge egress only |
| `guacamole` | Browser client and short-lived JSON connection exchange | Control and stream networks |
| `guacd` | RDP/VNC protocol translation | Stream network only |
| `network-guard` | Fail-closed host firewall policy for VM bridges | Host network with only `NET_ADMIN` added |
| controller socket proxy | Allows required Docker reads and mutations | Dedicated internal socket network |
| ingress socket proxy | Read-only Traefik service discovery | Separate internal socket network |

All server-demo resources use the `windocker-v21-demo-*`, `w21*`, or `WD21DEMO*` namespace. Planned Docker subnets are `172.30.21.0/24` through `172.30.26.0/24`. Preflight fails if those exact ranges or names are already used.

## Durable storage

The controller data root and the host path presented to Docker must be identical because the host daemon, not the controller container, resolves instance bind mounts.

```text
/var/lib/windocker-v21-demo/
  control.sqlite3              users, sessions, policy, readiness, jobs, audit
                               and durable Cloudflare sync/adoption state
  media-index.json             derived read-only catalog metadata
  secrets/
    cloudflare-access-policy-token  optional root-only API token
  cloudflare-policy-backups/   root-only pre-write JSON policy bodies
  instances/
    <instance-uuid>/
      instance.json            versioned VM configuration
      compose.yaml             generated per-VM workload
      credentials.env          mode-restricted runtime materialization
      media/windows.iso        temporary absolute link to central ISO
      oem/Payload/
        <original-name>.msix   one-time private copy for the guest
      windows/                 live sparse Windows virtual disk
      snapshots/               compressed archives and metadata
      rollbacks/               at most three transactional prior disks
      logs/

/srv/windocker-v21-demo/media/
  <operator-filename>.iso      central, read-only source
  <operator-filename>.msix     central, read-only source; multiple versions allowed
```

The media directory is mounted read-only in the controller. It accepts no browser writes. A rescan verifies regular non-symlink files, computes SHA-256 values, and regenerates the catalog atomically. Creation resolves a catalog ID back to the same canonical file and checksum.

An ISO is referenced through an absolute instance-local link during installation, avoiding a second 7–8 GB copy. The selected package is copied so that its original filename appears under `C:\OEM\Payload`. There is no installer script and nothing is automatically executed. Finalization removes the ISO link and the OEM mount from generated Compose while retaining the package copy in instance-owned storage.

SQLite uses foreign keys, WAL mode, a busy timeout, and full synchronous commits. Passwords, session tokens, and reversible Windows credentials are not stored as plaintext in the database.

## Identity and authorization layers

```text
Cloudflare policy       exact approved email can reach hostname
       |
Access JWT validation   signature + kid + issuer + audience + expiry + email
       |
Application session     administrator account or VM-specific workspace login
       |
Assignment binding      verified email must equal assigned email
       |
Operation policy        role, VM state, readiness, quota, clipboard, presence
```

The two public hostnames use different Access application audience tags. A token issued for the tester surface is invalid on the administrator surface. Local fallback requests are accepted only from configured LAN CIDRs and expose the administrator surface only.

The initial administrator is created from environment values and must replace the temporary password. More administrators may be added; they are equal in this demo. The database prevents deactivating the last active administrator.

When Cloudflare reconciliation is in Manage mode, local membership is the source of truth:

```text
active administrators --------------------> administrator Access policy
        |
        +-- union enabled assignments ----> VM-access Access policy
```

Mutations mark durable work Pending in the same transaction. A single serialized worker discovers/pins existing applications and policies, validates safe exact-email shape, backs up both policies, applies fellow membership before administrator membership, and verifies by rereading. Observe mode runs the same discovery/validation without writes. Structural drift pauses automatic ownership rather than guessing.

## Provisioning and readiness

```text
Draft
  -> Installing       VM created; ISO attached; package staged
  -> Preparing        Windows setup and administrator checks in progress
  -> Ready            protected baseline created; media detached; VM stopped
  -> Assigned         Ready VM has a current tester assignment

Any failed finalization -> Needs attention -> administrator repairs and retries
```

Finalization requires:

1. a staged `.msix` package;
2. an administrator-confirmed browser RDP session that reached the Windows desktop successfully;
3. a stopped VM before archive creation;
4. a protected baseline snapshot;
5. successful provisioning-media detachment.

The finalization job leaves the VM stopped. Assignment is rejected outside Ready/Assigned. An administrator can explicitly override that check by entering a reason; the actor, reason, and time are retained in readiness state and audit history. An overridden assignment does not falsely advance preparation state. If that VM is later finalized while the grant remains active, it moves directly to Assigned.

The protected baseline cannot be unprotected or deleted while it defines readiness. It remains available if a later tester restore is unsuitable.

## Lifecycle and job serialization

Visiting either browser surface is read-only with respect to VM power. Start, graceful Stop, Restart, snapshot, restore, undo, finalization, and deletion are explicit durable jobs.

Each VM has:

- one database-level active-job admission check;
- one process operation mutex;
- one instance-directory lock.

These layers prevent disk mutation and lifecycle recreation from running concurrently. Jobs in progress when the controller exits are marked Interrupted on restart; destructive work is never silently replayed.

Automatic power-down is a maximum continuous runtime, not user-idle inference. It defaults to Never. When configured, the controller derives a deadline from Docker's container start time and enqueues the same serialized Stop operation. The UI displays the deadline. Presence does not extend it.

## Presence model

The browser sends short heartbeats identified as either:

- `workspace`: the control panel is open;
- `desktop`: a browser desktop has recently been requested/connected.

Records expire after 45 seconds without a heartbeat. Administrators see active tester presence before opening the same desktop or issuing disruptive actions. If presence is active, the API requires an explicit acknowledgement for Stop, Restart, Delete, Snapshot, Restore, Undo, or Finalize. Presence is advisory coordination, not a lock and not proof that Windows has no interactive user.

## Snapshot and restore state

```text
Save requested
  -> warn/confirm when running
  -> graceful stop
  -> sparse-aware tar stream
  -> multithreaded Zstandard compression, checksum, progress
  -> atomic archive + metadata commit
  -> optional restart (default on for a previously running VM)
```

The restart-after value can be changed while the job remains in a safe phase. Snapshot IDs are immutable and copyable; names and notes are mutable. The default tester quota is three. Administrator-protected snapshots do not count against it.

```text
Restore requested
  -> stop
  -> verify SHA-256 and archive paths/types
  -> extract to staging
  -> rename current disk to rollback
  -> atomically install restored disk
  -> activate matching Windows credential revision
  -> remain stopped
```

Undo atomically swaps the immediately applicable rollback back into service and preserves the displaced disk as a reverse rollback. At most three rollback directories are retained. Snapshots and rollback disks share the same NVMe host and are not disaster-recovery backups.

## Guest network path

The Windows workload joins only its own `w21*` bridge. It does not publish RDP, VNC, or installation-console ports on the Linux host. Small relay containers join both that bridge and the shared internal stream network; the Windows container never joins the controller network.

The host guard permits same-VM relay traffic and public IPv4 internet, but denies host gateways, control networks, other VM bridges, RFC 1918, carrier-grade NAT, link-local, multicast, and reserved ranges. IPv6 is disabled on VM bridges and rejected fail-closed if observed. Start/Restart requires guard health, and a short monitor stops running guests if guard health is lost.

## Compatibility boundary

Core models, storage, Docker generation, and snapshot code are shared with the original Tauri desktop interface. Server-enrolled instances should be managed only through the server control plane so two interfaces cannot race over the same disk. The server demo's browser policy is intentionally narrower than the local desktop application's historical import capabilities.
