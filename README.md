# WinDocker GUI

WinDocker GUI is a Linux control plane for administrator-managed Windows virtual machines. It creates isolated [dockur/windows](https://github.com/dockur/windows) workloads, exposes each desktop through an encrypted browser session, and gives each assigned tester a small self-service control panel.

The server-demo deployment is designed for one headless Linux server:

- administrators use `https://admin-vms.ellisoneitel.com` to create and prepare VMs;
- testers use stable links under `https://vms.ellisoneitel.com/v/<workspace-id>`;
- opening a workspace never starts its VM;
- Cloudflare Access verifies an approved email before the application accepts a login;
- each VM is bound to one verified tester email, while application administrators retain audited access;
- the LAN-only fallback is `https://10.0.0.148:8443` and is administrator-only.

No Windows ISO, application package, VM disk, snapshot, credential, generated certificate, or runtime database is included in Git.

## Implemented workflow

### Administrator surface

- Bootstrap one administrator, force a password change at first login, and add more equal administrators later.
- Scan a read-only server media directory containing one or more Windows ISOs and `.msix` package versions. There is no browser media-upload endpoint.
- Create a Windows 11 Pro VM with configurable disk, RAM, and processors. Disk capacity defaults to 64 GB.
- Reference the selected ISO from central server storage and copy the selected package once, preserving its original filename, to `C:\OEM\Payload` for manual installation.
- Reveal the generated local Windows credentials only after re-entering the administrator password.
- Track preparation as Draft, Installing, Preparing, Ready, Assigned, or Needs attention.
- Finalize only after package staging and browser RDP validation. Finalization creates a protected baseline, detaches provisioning media, leaves the VM stopped, and marks it Ready.
- Block assignment before Ready unless an administrator supplies an explicit audited override reason.
- Assign a VM to one Cloudflare-authenticated email, rotate or revoke its workspace credentials, and optionally set an expiration. Access is unlimited by default.
- Reconcile active administrators and enabled/unexpired VM assignments into the two existing exact-email Cloudflare Access policies, with observe/manage modes, drift protection, retries, and pre-write backups.
- See whether a tester has the workspace page open or an active browser desktop before performing a disruptive operation.
- Configure Start, Stop, Restart, snapshot quota, clipboard availability, clipboard default, and an optional maximum continuous runtime. Automatic power-down defaults to Never.

### Tester surface

- Sign in through Cloudflare email authentication and then the VM-specific link credentials.
- Explicitly Start, Stop, or Restart the assigned VM. Page visits never trigger power changes.
- Open a short-lived Apache Guacamole RDP session that automatically supplies the local Windows account.
- Save, rename, restore, delete, and copy the stable ID of personal snapshots, subject to administrator policy.
- See administrator-protected snapshots that were deliberately published to the workspace.
- Undo the last restore if the restored state is unsuitable.
- Confirm that saving a running VM snapshot stops it; choose whether it should start again afterward. The restart option defaults on and remains editable during safe job phases.
- Enable bidirectional text clipboard only when the administrator allows it. The setting applies to the next connection or reconnect. File transfer is always disabled.

Testers cannot upload files, select server media, view Windows credentials, change VM hardware, assign users, or bypass readiness policy.

## Security boundaries

- Cloudflare Tunnel publishes two hostnames without opening an inbound public port or creating a DNS record per VM.
- Cloudflare Access is the outer identity layer. The origin independently validates the RS256 Access JWT issuer, audience, expiry, signature, and email.
- The optional Cloudflare policy token is root-only, account-scoped to Access application/policy editing, absent from container environment values, and disabled by default.
- Application sessions are HttpOnly, secure, CSRF-protected, and idle-independent. The selected Cloudflare Access session duration for this demo is one month.
- Guacamole connection descriptions are encrypted, signed, and expire after 60 seconds. Guest RDP/VNC ports are not published on the host.
- Each VM receives a private bridge and limited relay containers. A fail-closed host network guard permits public internet egress while denying the Linux host, Docker control networks, other VMs, LAN/private ranges, link-local networks, and reserved destinations.
- VM Start and Restart are blocked if network isolation is unhealthy. Running VMs are stopped if guard health is lost.
- The controller reaches Docker through a dedicated API-filtering socket proxy. This reduces exposure but does not remove Docker-equivalent host authority; a dedicated host remains the recommended production boundary.
- The demo has no backup subsystem. Snapshots are restore points inside the same host and are not backups.

Read [Security model](docs/security.md) before deployment.

## Server requirements

- Linux x86-64 with hardware virtualization enabled.
- Docker Engine and Docker Compose v2.
- `/dev/kvm` readable and writable by Docker workloads.
- The reserved address `10.0.0.148` on the server for the LAN fallback, or deliberate configuration changes before bootstrap.
- NVMe-backed storage for `/var/lib/windocker-v21-demo` and `/srv/windocker-v21-demo/media`.
- At least 100 GB free beyond the current operation's storage requirement.
- A legally obtained multi-edition Windows ISO and one or more `.msix` packages supplied by the operator.
- A Cloudflare-managed domain and a remotely managed Cloudflare Tunnel.

The deployment explicitly rejects mergerfs for its data and media roots and uses namespaced container, network, bridge, and firewall identifiers to avoid the server's unrelated Docker workloads.

## Safe preparation order

These commands prepare configuration; only the final `docker compose up` command starts the demo.

1. Complete the two-app Cloudflare setup in [Cloudflare demo setup](docs/cloudflare-demo.md). Record the tunnel token and both Access audience tags.
2. Review and, if necessary, change the values in [`deploy/.env.example`](deploy/.env.example).
3. Generate local configuration and secrets:

   ```bash
   sudo ./deploy/bootstrap-private.sh
   ```

   Cloudflare policy synchronization remains disabled. After the base demo works, follow [Cloudflare policy synchronization](docs/cloudflare-policy-sync.md) to install its separate scoped token and adopt the existing policies in observe mode first.

4. Copy only the top-level `.iso` and `.msix` files from the operator staging directory. Existing destination files are never overwritten:

   ```bash
   sudo ./deploy/stage-media.sh /home/ellisoneitel/docs /srv/windocker-v21-demo/media
   ```

5. Run the read-only host preflight. It checks KVM, storage, mergerfs, the fixed 100 GB reserve, media, port `8443`, the local IP, planned Docker subnets, container-name conflicts, and Compose rendering:

   ```bash
   sudo ./deploy/preflight-server-demo.sh
   ```

6. Only after reviewing the preflight result, build and start the isolated stack:

   ```bash
   docker compose --env-file deploy/.env -f deploy/compose.yaml up -d --build
   ```

The repository does not run this deployment automatically. Read [Server-demo deployment](docs/private-deployment.md) for the full staged rollout and rollback procedure.

## First VM

1. Sign in at the administrator hostname with the bootstrap email and temporary password, then set a new password.
2. Remove `WINDOCKER_BOOTSTRAP_PASSWORD` from `deploy/.env` and recreate only the controller.
3. Rescan the read-only media catalog and create a VM. Windows 11 Pro, `en-US`, and the local account `winDocker` are configured defaults; Pacific time is an explicit administrator verification during finalization.
4. Start the VM and finish Windows installation through the administrator installation console.
5. Confirm the package exists at `C:\OEM\Payload\<original-filename>`; install it manually if the test image requires it.
6. Open the encrypted RDP desktop and confirm that automatic Windows sign-in reaches the desktop without a reconnect or authentication error.
7. Review the finalization checklist, explicitly confirm the working RDP session, and finalize. The resulting protected baseline is the recovery point if a later restore fails.
8. Assign the Ready VM to the tester's exact Cloudflare-authenticated email and share its path link, username, and generated password through a private channel.

## Validation

Run the repository's isolated checks without deploying the stack:

```bash
./scripts/check-repository.sh
./scripts/test-container.sh
docker compose --env-file deploy/.env.example -f deploy/compose.yaml config --quiet
```

CI also builds and smoke-tests the packaged controller, exercises the network guard in an isolated container namespace, and rejects tracked media, secrets, runtime state, and files larger than 10 MiB.

## Documentation

- [Architecture and state model](docs/architecture.md)
- [Cloudflare demo setup](docs/cloudflare-demo.md)
- [Cloudflare Access policy synchronization](docs/cloudflare-policy-sync.md)
- [Server-demo deployment](docs/private-deployment.md)
- [Security model](docs/security.md)
- [Operations and recovery](docs/operations.md)
- [HTTP API](docs/api.md)

## Current boundaries

- One Linux/KVM server; no scheduler, clustering, or high availability.
- One active tester is expected per VM.
- Administrators have one equal role rather than granular RBAC.
- Cloudflare email OTP and managed exact-email Allow policies are used for the demo; organization SSO is a future identity-provider change.
- No tester file delivery, browser upload, direct RDP port, automated application installation, automated backups, or public inbound listener.
- Presets, multi-host placement, trusted local certificates, and production disaster recovery remain future work.
