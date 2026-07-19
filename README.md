# WinDocker GUI

WinDocker is a Linux control plane for administrator-managed Windows virtual machines. An administrator uploads installation media, configures a VM, and assigns a private workspace link. The assigned fellow signs in, explicitly starts the VM, and opens an automatically authenticated Windows desktop in a browser.

The repository contains two compatible interfaces:

- a browser control plane for a single Linux server, administrators, and per-VM fellow workspaces;
- the original Tauri desktop application for local instance management during migration.

No Windows media, VM disks, credentials, payloads, snapshots, or runtime instance data are included in Git.

## What is implemented

- Browser administrator console with a one-time bootstrap administrator.
- Browser upload of one Windows ISO and an optional single file or folder payload. Imports are copied into the instance; no source folder remains live-mounted.
- Durable SQLite jobs for imports, VM lifecycle actions, snapshots, restores, and undo operations.
- One access assignment per VM with a separate workspace URL, username, password, optional expiration, immediate rotation, and session revocation.
- Fellow workspace controls for Start, Stop, Restart, Open desktop, snapshot save/load, rename, delete, copyable support references, and Undo last restore.
- Visiting a fellow URL never starts its VM.
- Per-VM automatic power-down limits, disabled by default and enforced as a configurable maximum continuous runtime.
- Automatic Windows desktop sign-in through Apache Guacamole using short-lived encrypted JSON authentication.
- Cold Zstandard snapshots with checksums, live progress, safe cancellation, immutable IDs, mutable names/notes, and configurable fellow quotas (three by default).
- Administrator-protected snapshots that can be explicitly published to a fellow without counting against their personal quota.
- Transactional restores that preserve the prior disk, remain stopped after success, and retain up to three rollback disks.
- Encrypted reversible Windows credentials, Argon2id account passwords, HttpOnly sessions, CSRF protection, login throttling, and an audit log.
- Per-VM relay topology with no directly published guest ports.
- A fail-closed host firewall guard that blocks guests from the Linux host, control networks, other VMs, LAN/private ranges, carrier-grade NAT, and link-local destinations while retaining normal public internet access.
- Private HTTPS ingress on one LAN server with a generated self-signed certificate. Public-domain deployment and organization SSO are intentionally later stages.

## Requirements

- A Linux x86-64 host with hardware virtualization enabled.
- `/dev/kvm` available to Docker workloads.
- Docker Engine and Docker Compose v2.
- Enough host RAM and storage for the chosen concurrent VM count.
- A legally obtained Windows ISO supplied by the administrator.

The Windows runtime is based on [dockur/windows](https://github.com/dockur/windows). Browser desktop streaming uses [Apache Guacamole 1.6.0](https://guacamole.apache.org/doc/gug/guacamole-docker.html).

## Private single-server quick start

This deployment is intended for a trusted physical LAN and uses a self-signed certificate. Browser certificate warnings are expected until a trusted certificate is installed.

```bash
cd deploy
./bootstrap-private.sh windocker.local /var/lib/windocker
```

Add `windocker.local` to local DNS or each administrator machine's hosts file, then start the stack:

```bash
docker compose --env-file .env -f compose.yaml up -d --build
```

Open `https://windocker.local`, accept the private certificate warning, and sign in with the bootstrap credentials entered by the script. After the first successful sign-in, remove the two `WINDOCKER_BOOTSTRAP_*` lines from `deploy/.env`, then recreate the controller so the plaintext bootstrap password is no longer present in its environment:

```bash
docker compose --env-file .env -f compose.yaml up -d --force-recreate controller
```

Read [Private deployment](docs/private-deployment.md) before enrolling a VM. In particular, the controller's Docker socket access is equivalent to root authority on the host and the network guard must remain healthy.

## Fellow workflow

1. The administrator installs and prepares Windows, then creates or rotates an access assignment.
2. The administrator sends the generated workspace URL, username, and one-time-displayed password through an appropriate private channel.
3. The fellow opens the URL and signs in. The VM remains stopped until Start is selected.
4. Open desktop creates a short-lived browser session and signs into the configured local Windows administrator account automatically.
5. Before a risky test, Save snapshot warns that a running VM must restart. “Start the VM again when the snapshot is ready” defaults on and remains editable until finalization.
6. Loading a snapshot leaves the VM stopped. If the result is unsuitable, Undo last restore returns to the immediately preceding disk.
7. The fellow can copy a stable snapshot reference when reporting a test state to an administrator.

Fellows have no file-upload endpoint or UI. Only an administrator can import media when creating a VM.

## Desktop application

The existing local application remains available:

```bash
npm ci
npm run tauri dev
```

For a packaged local install, use the existing build workflow:

```bash
./scripts/check-host.sh
./scripts/build-container.sh
```

The desktop interface manages the same instance directory format, but server-enrolled instances should be managed from one interface at a time.

## Validation

Run the complete isolated test build:

```bash
./scripts/test-container.sh
```

It runs frontend tests, the desktop Rust test suite, and the server-feature Rust suite. Repository safety checks reject tracked VM media, runtime state, credentials, oversized files, and recognizable secrets:

```bash
./scripts/check-repository.sh
```

## Documentation

- [Architecture](docs/architecture.md)
- [Private deployment](docs/private-deployment.md)
- [Security model](docs/security.md)
- [Operations and recovery](docs/operations.md)
- [HTTP API](docs/api.md)

## Current boundaries

- Linux/KVM is the supported server platform.
- The first deployment supports one server and one bootstrap administrator.
- One active fellow is expected per VM.
- Automatic power-down defaults to never; administrators may configure a 1-minute to 7-day continuous-runtime limit per VM.
- Public DNS, trusted ACME certificates, port 443 internet exposure, organization SSO, multi-server scheduling, and high availability are later phases.
