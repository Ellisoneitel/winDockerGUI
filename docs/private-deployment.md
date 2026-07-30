# Server-demo deployment

This procedure deploys the standalone `v2.2-cloudflare-policy-sync` branch to one headless Linux host. It is intentionally split into review gates. Nothing in bootstrap, token installation, media staging, or preflight starts a container.

Public access uses an outbound Cloudflare Tunnel. The only host-published port is the administrator-only LAN fallback at `10.0.0.148:8443`. The Compose project and every fixed resource name are scoped to `windocker-v21-server-demo` / `windocker-v21-demo-*` so unrelated containers are not selected by normal lifecycle commands.

## Gate 0: preserve the existing server

Before changing anything, record the current state without stopping or recreating it:

```bash
docker ps --format 'table {{.Names}}\t{{.Image}}\t{{.Ports}}'
docker compose ls
docker network ls
ss -ltn
ip -brief address
df -hT
findmnt -t fuse.mergerfs
```

Do not prune containers, images, volumes, or networks. Do not modify an existing reverse proxy. The demo uses port `8443`, an outbound tunnel, and its own Docker subnets specifically so an existing port-`443` service can remain untouched.

The planned resources are:

- containers: `windocker-v21-demo-controller`, `-guacamole`, `-guacd`, `-network-guard`, `-controller-socket`, `-ingress-socket`, `-ingress`, and `-cloudflared`;
- networks: `windocker-v21-demo-control`, `-stream`, `-controller-socket`, `-ingress-socket`, `-edge`, and `-identity-egress`;
- subnets: `172.30.21.0/24` through `172.30.26.0/24`;
- managed VM bridge prefix: `w21`;
- firewall chain prefix: `WD21DEMO`;
- local listener: `10.0.0.148:8443` only.

Stop if any item conflicts. Change the branch configuration deliberately and rerun tests rather than deleting the existing resource.

## Gate 1: retrieve the reviewed branch

From a directory that is not an existing runtime data root:

```bash
git clone --branch v2.2-cloudflare-policy-sync --single-branch https://github.com/Ellisoneitel/winDockerGUI.git windocker-v21-server-demo
cd windocker-v21-server-demo
git status --short
git rev-parse --abbrev-ref HEAD
```

The status should be empty and the branch should be exactly `v2.2-cloudflare-policy-sync`. Do not place ISO/package files inside the repository.

## Gate 2: Cloudflare configuration

Complete [Cloudflare demo setup](cloudflare-demo.md) before running bootstrap. It produces three required values:

- the remotely managed tunnel token;
- the audience tag for the administrator Access application;
- the audience tag for the tester Access application.

Cloudflare policy synchronization uses a different, narrowly scoped Account API token. Leave it disabled during the initial stack deployment; install and adopt it only at Gate 10.

It also creates only two public hostnames, once:

- `admin-vms.ellisoneitel.com` -> `http://ingress:8080`;
- `vms.ellisoneitel.com` -> `http://ingress:8080`.

Individual VM links are paths, so creating a VM never requires another DNS or Tunnel route.

## Gate 3: inspect configuration

Review [`deploy/.env.example`](../deploy/.env.example) and [`deploy/compose.yaml`](../deploy/compose.yaml). Defaults for this server are:

```text
local fallback: 10.0.0.148:8443
LAN allowlist:   10.0.0.0/24, 127.0.0.1/32
data root:       /var/lib/windocker-v21-demo
media root:      /srv/windocker-v21-demo/media
Cloudflare team: https://ellisoneitel.cloudflareaccess.com
```

Confirm both storage locations resolve to the NVMe filesystem and not mergerfs:

```bash
findmnt -T /var/lib
findmnt -T /srv
df -hT /var/lib /srv
```

Standard Linux server practice is to keep application state below `/var/lib/<application>` and operator-managed large media below `/srv/<application>`. The chosen split follows that convention while keeping both on the server's NVMe SSD.

If the NVMe mount is elsewhere, set `WINDOCKER_DATA_ROOT` and `WINDOCKER_MEDIA_ROOT` only after checking that the exact same absolute data-root path can be bind-mounted into the controller. The bootstrap and preflight scripts reject mergerfs.

## Gate 4: one-time bootstrap

Run:

```bash
sudo ./deploy/bootstrap-private.sh
```

The script prompts for:

- bootstrap administrator email;
- display name;
- a 12+ character temporary password;
- administrator Access audience tag;
- tester Access audience tag;
- Cloudflare Tunnel token.

It generates separate controller and Guacamole secrets, creates NVMe directories, creates a one-year self-signed certificate for `10.0.0.148`, and writes `deploy/.env` with mode `0600`. It refuses to replace an existing environment or certificate. It does not invoke Docker.

The bootstrap writes `WINDOCKER_CF_SYNC_MODE='disabled'` and does not request or store a Cloudflare policy API token.

Review only non-secret keys without printing values:

```bash
sed -n 's/=.*$/=<redacted>/p' deploy/.env
stat -c '%a %U:%G %n' deploy/.env deploy/certs/private.key
```

Never commit `deploy/.env` or `deploy/certs/`.

## Gate 5: stage operator media

The known source directory is `/home/ellisoneitel/docs`. The Windows ISO is central provisioning media; it is not copied into each guest. Each selected package is copied once to its instance with its original name.

First list candidates without modifying them:

```bash
find /home/ellisoneitel/docs -maxdepth 1 -type f \( -iname '*.iso' -o -iname '*.msix' \) -printf '%f\t%s bytes\n'
```

Then stage them:

```bash
sudo ./deploy/stage-media.sh /home/ellisoneitel/docs /srv/windocker-v21-demo/media
```

The helper considers only top-level regular `.iso`/`.msix` files, preserves filenames/timestamps, rejects symlinks, refuses overwrite, attempts reflink copies, makes destinations read-only, and leaves the 100 GB reserve. It does not remove the source files.

Multiple package versions are allowed. The administrator selects the exact filename/hash when creating a VM. No other file type is delivered.

## Gate 6: read-only preflight

Run:

```bash
sudo ./deploy/preflight-server-demo.sh
```

It checks:

- Docker Engine and Compose v2 respond;
- `/dev/kvm` is readable/writable;
- both storage roots exist and are not mergerfs;
- 100 GB is currently free on the data filesystem;
- at least one ISO and `.msix` exist;
- `10.0.0.148` is assigned to the host;
- TCP `8443` is free;
- all six planned Docker subnets are unused;
- no fixed demo container name exists;
- the complete Compose model renders with current values.
- when policy synchronization is observe/manage, the Account ID and root-owned mode-`0600` policy token are valid locally.

The last line must be `Preflight passed. Nothing was changed and no container was started.` Resolve every Blocked result rather than bypassing it.

## Gate 7: build only

Building creates images and cache layers but starts no service:

```bash
docker compose --env-file deploy/.env -f deploy/compose.yaml build controller network-guard
```

Review the result:

```bash
docker image inspect windocker/v21-server-demo-controller:local --format '{{.Id}} {{.Created}}'
docker image inspect windocker/v21-server-demo-network-guard:local --format '{{.Id}} {{.Created}}'
```

The other images are digest-pinned and are fetched on first start/pull. If policy requires a distinct pull approval, run `docker compose ... pull` as its own reviewed gate.

## Gate 8: first start

Only this command launches the stack:

```bash
docker compose --env-file deploy/.env -f deploy/compose.yaml up -d
```

It must not be run until the host-network firewall changes made by `network-guard` have been reviewed and approved. Immediately inspect only the scoped project:

```bash
docker compose --env-file deploy/.env -f deploy/compose.yaml ps
docker compose --env-file deploy/.env -f deploy/compose.yaml logs --tail=200 controller ingress cloudflared network-guard
docker inspect --format '{{.State.Health.Status}}' windocker-v21-demo-network-guard
```

Do not use unscoped stop/remove commands. Existing containers should retain the same IDs and status recorded at Gate 0.

## Gate 9: validate both ingress paths

### LAN administrator fallback

From an allowed LAN machine, open:

```text
https://10.0.0.148:8443
```

Accept the expected self-signed certificate warning. Only the administrator surface should be available. A public health check reveals no internals:

```bash
curl --insecure https://10.0.0.148:8443/api/v1/healthz
```

Expected body:

```json
{"status":"ok"}
```

### Cloudflare paths

Open `https://admin-vms.ellisoneitel.com`. Cloudflare should request email authentication, deny unlisted emails, and then show the application administrator login.

Open `https://vms.ellisoneitel.com/v/not-a-real-workspace`. Cloudflare should authenticate an approved tester email; the application should then report that the workspace does not exist without revealing fleet data.

Test these negative cases before creating a VM:

- no Access authorization cookie/header -> Cloudflare denial;
- approved tester email at administrator hostname -> Access policy denial;
- tester Access JWT replayed to administrator hostname -> origin audience rejection;
- public hostname sent directly to `10.0.0.148:8443` -> host/surface rejection;
- local fallback attempt to a tester route -> application rejection.

## Gate 10: secure the bootstrap account

Sign in with the bootstrap email and temporary password. The UI must force a password change before fleet operations.

After changing it, remove only the plaintext bootstrap password line and recreate only the controller:

```bash
sed -i '/^WINDOCKER_BOOTSTRAP_PASSWORD=/d' deploy/.env
docker compose --env-file deploy/.env -f deploy/compose.yaml up -d --no-deps --force-recreate controller
```

Retain `WINDOCKER_BOOTSTRAP_EMAIL` if desired; with an existing database it does not recreate the user. Never remove/rotate `WINDOCKER_MASTER_KEY` or `GUACAMOLE_JSON_SECRET` during this cleanup.

## Gate 10.5: adopt Cloudflare policies

Complete [Cloudflare Access policy synchronization](cloudflare-policy-sync.md). Install the least-privilege token in `observe` mode, run preflight, recreate only the controller, and use **Test without writes**. Ensure every existing Cloudflare email is represented by an active local administrator or enabled assignment before enabling `manage`.

Do not proceed to coworker credentials until the admin page reports **Synced**. The first manage pass writes protected copies of both original policies below the NVMe data root.

## Gate 11: first acceptance VM

Use one disposable test VM before a coworker demo:

1. Rescan Media and confirm both hashes.
2. Create with Windows 11 Pro, 64 GB disk, resources suitable for the host, and the intended package version.
3. Verify creation does not start it.
4. Start explicitly and install Windows through administrator VNC.
5. Confirm package filename/location and manual installation behavior.
6. Enable RDP and confirm administrator browser RDP automatic sign-in.
7. Finalize; verify a protected baseline exists, media shows Detached, status is Ready, and VM is Stopped.
8. Assign it to a test email with unlimited expiration.
9. Wait for Cloudflare Access status to become Synced, then verify a different approved Access email cannot use the VM credentials.
10. Verify the assigned email can log in but the VM remains stopped.
11. Exercise Start, browser desktop, clipboard off/on reconnect, Restart, Stop, save snapshot with both restart choices, rename/copy ID, restore, Undo, and protected-baseline restore.
12. Confirm administrator presence indicators and disruptive-operation acknowledgement.
13. Rotate assignment and confirm the old path/session no longer work.
14. Revoke access and confirm status returns to Ready.

Do not use coworker data during this acceptance VM.

## Routine upgrades

1. Stop all managed VMs through the UI.
2. Confirm no `com.windocker.role=guest` container is running.
3. Fetch and review the exact branch diff.
4. Rerun repository tests and preflight.
5. Build new local images.
6. Recreate only the demo Compose project.
7. Check health and run a disposable-VM smoke test.

Because automated backups are disabled, do not perform an upgrade that changes persistent schemas on a valuable demo state without first approving a separate manual/off-host preservation procedure. That procedure is intentionally not automated by this branch.

## Rollback and removal

Application rollback means redeploying a known compatible commit against data whose schema it understands. Never assume an older binary can read a newer database. Review migrations before selecting a commit.

To stop/remove only demo containers and networks after every managed VM is stopped:

```bash
docker compose --env-file deploy/.env -f deploy/compose.yaml down
```

This leaves host directories in place. Do not use `down -v`, `docker system prune`, or manually remove shared Docker resources. Firewall cleanup is performed by the scoped guard shutdown; verify no `WD21DEMO` hooks remain only after the guard exits and no managed guest runs.

Data/media deletion is a separate destructive host-administrator decision and is not part of normal Compose teardown.
