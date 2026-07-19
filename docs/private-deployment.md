# Private deployment

This stage targets one Linux server and users on the same physical LAN. It intentionally uses a self-signed certificate so the complete HTTPS/WebSocket path can be tested before public DNS or ACME automation is introduced.

## Host preparation

Confirm Docker, Compose, and KVM before starting:

```bash
docker version
docker compose version
test -r /dev/kvm && test -w /dev/kvm
```

Size the host for concurrent Windows guests, not merely configured guests. Leave capacity for Linux, Docker, the controller, compression work, and temporary restore extraction. Snapshot creation needs free space roughly equal to the currently allocated Windows disk plus safety headroom.

## Bootstrap

Run as an account allowed to create the selected data directory:

```bash
cd deploy
./bootstrap-private.sh windocker.local /var/lib/windocker
```

The script creates:

- `deploy/.env` with mode `0600`;
- a 256-bit controller master key;
- a separate 128-bit Guacamole JSON key;
- bootstrap administrator credentials;
- a self-signed private certificate;
- private instance and inbox directories.

Neither `.env` nor generated certificates are tracked by Git.

Start the stack:

```bash
docker compose --env-file .env -f compose.yaml up -d --build
docker compose --env-file .env -f compose.yaml ps
```

Add the chosen hostname to local DNS. A temporary hosts-file entry also works:

```text
192.168.1.50 windocker.local
```

Open `https://windocker.local` and accept the expected private-certificate warning. After the administrator has successfully signed in, remove the bootstrap username/password lines from `.env` and recreate the controller so those plaintext values leave the container environment. The stored Argon2id hash remains in SQLite.

```bash
docker compose --env-file .env -f compose.yaml up -d --force-recreate controller
```

## Enrolling an existing desktop instance

Stop the VM first. Copy its complete instance UUID directory into:

```text
/var/lib/windocker/instances/<instance-uuid>
```

Restart only the controller service:

```bash
docker compose --env-file .env -f compose.yaml restart controller
```

Reconciliation imports the existing restricted Windows credential into the encrypted credential store, adds a default policy, indexes snapshots as administrator-owned, and rewrites the Compose topology for dispatcher mode. It does not start the VM.

## Creating a new instance

Use New instance in the administrator console. The browser streams the ISO and optional payload to the server inbox. After upload, a durable job validates and moves those sources into the instance. Folder imports preserve their contents but not the selected outer folder. No payload script is created or run.

Open the administrator installation console after starting the VM. Complete Windows installation normally. Once RDP is available, Open desktop uses the faster RDP browser path.

## Assignment

Open Access for the prepared VM and create an assignment. Copy the generated URL, username, and password immediately; the password is not recoverable from the UI. Rotation replaces the public ID and password and deletes prior fellow sessions. Optional expiration may be omitted during the private test.

## Health checks

```bash
docker inspect --format '{{.State.Health.Status}}' windocker-network-guard
curl --insecure https://windocker.local/api/v1/healthz
docker compose --env-file .env -f compose.yaml logs --tail=200 controller ingress guacamole guacd network-guard
```

VM starts fail closed when the network guard or `windocker-stream` network is unavailable. Do not bypass that failure to get a guest running.

## Stop and upgrade

Stop every managed VM before taking down the full control stack. The network guard is part of the security boundary and must remain running while any VM is running. After verifying there are no running guest containers, stopping the stack does not delete instance state:

```bash
docker ps --filter label=com.windocker.role=guest
docker compose --env-file .env -f compose.yaml down
```

Avoid `down -v` and do not manually delete the configured data root. Before upgrading, back up `control.sqlite3`, every instance directory, `.env`, and the certificate key. The master key is required to decrypt Windows credentials.
