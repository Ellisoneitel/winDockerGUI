# WinDocker Studio v1

[![Quality](https://github.com/Ellisoneitel/winDockerGUI/actions/workflows/quality.yml/badge.svg)](https://github.com/Ellisoneitel/winDockerGUI/actions/workflows/quality.yml)

WinDocker Studio is a Linux desktop GUI for creating self-contained [Dockur Windows](https://github.com/dockur/windows) instances from a Windows ISO and an optional installation payload. It manages local VM storage, resources, lifecycle, access, and named cold snapshots without automating Windows or application installation.

![WinDocker Studio instance overview](docs/images/windocker-studio-overview.png)

_A stopped Windows instance with controlled resources, LAN access, an imported Codex Nightly `.msix` payload, and a named snapshot._

## What v1 implements

- A guided importer for a local Windows `.iso`.
- Optional import of one file (including `.msix`) or the **contents** of one folder.
- Copy or move modes. Move deletes the original only after a verified instance copy has been committed.
- A 64 GB default/minimum sparse virtual disk, expandable up to 2 TB; shrinking is deliberately blocked.
- RAM and virtual CPU controls.
- Local-only, one-LAN-address, and advanced all-interface publishing modes.
- Mandatory web-console authentication for every non-local bind.
- Start, stop, restart, pause, resume, browser console, and FreeRDP launch controls.
- Named snapshot creation, notes/rename, restore, and permanent deletion.
- Live snapshot progress (input, compressed output, throughput, and ETA), safe cancellation, and explicit cleanup of abandoned partial archives.
- Multithreaded Zstandard snapshot compression with backward-compatible restore of the original gzip format.
- Transactional snapshot restore with integrity verification and rollback of the previous disk.
- Per-instance operation isolation, so work on one VM does not freeze controls for every other VM.
- Configurable managed `instances` directory, runtime checks, Compose validation, and recent logs.
- `.deb` and AppImage builds through a reproducible Docker builder.

The application does **not** generate `install.bat`, PowerShell, registry edits, unattended application installers, or a persistent shared-folder mount. Imported payloads are only files under `C:\OEM\Payload`; installation is manual inside Windows.

## Project scope and media responsibility

This repository contains the management application only. It does not contain or redistribute Windows installation media, Windows virtual disks, snapshots, Microsoft Store packages, or the Codex nightly installer shown above. Users must provide their own legally obtained Windows ISO and any optional installer payload, and are responsible for having permission to use and distribute that media within their organization.

The import is intentionally one-time: WinDocker Studio copies the selected ISO and optional payload into the managed instance directory. It does not keep a live link to Downloads, a network share, or another source folder.

## Architecture

```mermaid
flowchart LR
    UI[React + Tauri desktop UI] --> Core[Rust management core]
    Core --> Compose[Per-instance Docker Compose project]
    Compose --> VM[Dockur Windows VM]
    VM --> Web[Browser console]
    VM --> RDP[RDP]
    Core --> Library[(Managed instances directory)]
    Library --> Media[Copied ISO and payload]
    Library --> Disk[Persistent Windows disk]
    Library --> Snapshots[Named compressed snapshots]
```

The Tauri command boundary validates input and serializes mutations per instance. Every instance receives its own Compose project, copied installation media, persistent disk directory, credentials, logs, and snapshots. Docker provides the virtualization runtime, while KVM supplies hardware acceleration. Stopping or removing the container does not remove the instance-owned Windows disk.

## Host prerequisites

The runtime needs Linux, hardware virtualization, Docker Engine, Docker Compose v2, and access to `/dev/kvm`. Check the current account:

```bash
./scripts/check-host.sh
```

On Ubuntu/Debian, a typical one-time permission setup is:

```bash
sudo usermod -aG docker,kvm "$USER"
```

Log out completely and log back in after changing group membership. Docker group membership is effectively root-level host access; only grant it to trusted local users.

## Build and test without installing Rust

The container builder installs Node, Rust, WebKitGTK headers, and Tauri packaging dependencies inside an isolated build image:

```bash
./scripts/test-container.sh
./scripts/build-container.sh
```

Bundles are exported below `artifacts/`:

- `artifacts/appimage/WinDocker Studio_1.0.0_amd64.AppImage`
- `artifacts/deb/WinDocker Studio_1.0.0_amd64.deb`

Install the Debian package with `sudo apt install ./artifacts/deb/*.deb`, or make the AppImage executable and run it. Docker and KVM remain host runtime prerequisites rather than package-managed dependencies. If the account database contains the `docker` group but the running GUI does not, Settings and `scripts/check-host.sh` identify that stale-session case explicitly; close all application windows and launch from a fresh login session.

For frontend-only development on this host:

```bash
npm install
npm run dev
```

For a native Tauri development window, install the [Tauri Linux prerequisites](https://v2.tauri.app/start/prerequisites/#linux), Rust, and then run `npm run tauri dev`.

## First use

1. Open **Settings** and confirm Docker Engine, Compose, and KVM are ready. Choose the instances directory if the default is not appropriate.
2. Select **New instance** and choose a Windows ISO. WinDocker Studio validates and imports the ISO; it never downloads Windows.
3. Optionally choose one payload file or one payload folder. Folder import copies its contents, not a live mount or link.
4. Choose resources and access. The default is 64 GB disk and `127.0.0.1` access.
5. Create the instance, then press **Start**. Monitor Dockur's Windows installation flow in the web console.
6. In Windows, open `C:\OEM\Payload` and manually install the `.msix` or other files you supplied.

Stopping an instance runs `docker compose down`; it does not delete the virtual disk. Windows installation progress, installed programs, and files remain under the instance's `windows/` directory.

## Storage layout

Each UUID-named instance is independent:

```text
instances/<uuid>/
├── instance.json          non-secret instance metadata
├── .env                   ports and resource values (0600)
├── credentials.json       local credential source (0600)
├── credentials.env        Docker environment credentials (0600)
├── compose.yaml           generated, pinned Dockur configuration
├── media/windows.iso      imported ISO
├── oem/Payload/           imported file or folder contents
├── windows/               persistent virtual disk
├── snapshots/             named metadata and .tar.zst archives (legacy .tar.gz supported)
├── rollbacks/             up to three restore rollback disks
└── logs/
```

The OEM directory is mounted read-only. There is intentionally no top-level OEM script, so Dockur has nothing to auto-execute. The ISO and payload sources are not mounted from Downloads or any other external folder.

The virtual disk is sparse: its configured capacity is not the same as immediate host usage. A new 64 GB disk grows as Windows writes to it. ISO bytes, payload bytes, snapshots, and rollback disks do consume additional real host storage. Snapshot archives contain `windows/` only; ISO and payload data are not duplicated in every snapshot.

Increasing an existing disk changes the virtual device capacity. Windows shows the added capacity as unallocated space, so extend the system partition manually in Windows Disk Management afterward. Shrinking is not supported.

## Snapshot semantics

- Snapshots are cold: a running VM is stopped before archiving.
- New archives use sparse-aware, multithreaded Zstandard compression at level 6. No host `zstd` command is required.
- Progress is measured against real allocated source bytes rather than sparse virtual capacity, and also reports current archive size, throughput, and ETA. It stays below 100% until the archive is durably committed.
- Compression and pre-commit restore phases can be cancelled. The archive process is stopped and reaped, temporary data is removed, and a previously running VM is returned to service.
- A crash or hard failure can leave a hidden `.partial` file. It is never treated as a restore point or deleted silently; the Snapshots tab lists it and offers confirmed cleanup while the instance is idle.
- The archive receives a SHA-256 digest while it is written, avoiding a second full read after creation.
- Restore accepts current `.tar.zst` and legacy `.tar.gz` archives, verifies the digest, and rejects links, devices, absolute paths, and traversal entries before extraction.
- The restored disk is extracted first; the current disk is then atomically moved to `rollbacks/` before the replacement is installed.
- The latest three restore rollbacks are retained automatically.
- Deleting a named snapshot deletes its archive but does not alter the active VM.

For a whole-instance backup, stop the VM and copy its entire UUID directory to another filesystem. That preserves configuration, ISO, payload, current disk, and snapshots together.

## LAN access and security

LAN access is possible because Docker can publish the web and RDP ports on a host interface instead of only `127.0.0.1`.

- **This computer only:** binds to `127.0.0.1`.
- **Local network:** binds to one address currently assigned to the host. This is the recommended remote-access mode.
- **All interfaces:** binds to `0.0.0.0`; use only when you understand every attached network.

Dockur's protected web console uses HTTP Basic authentication but does not add TLS. The GUI therefore forces a password for LAN/all-interface modes and warns against public exposure. Do not port-forward the web console to the internet. Prefer an existing VPN for access beyond the trusted LAN; use RDP with the Windows account for routine remote work.

The protected web console username is the Windows username selected during creation; its password is the separate web console password.

Instance credentials are stored only in the managed instance directory with owner-only permissions. They are not written into `instance.json`, committed to this repository, or embedded in generated Compose YAML. The repository's automated safety check also rejects common credential files and recognizable secret formats before changes can pass CI.

## Generated runtime

The generated Compose project pins:

```text
dockurr/windows:5.15@sha256:09492bed67ec22998fd7dbebcf0b9fca2bb2eab5850c5617f84e3d8ecb7ddebf
```

It passes only `/dev/kvm` and `/dev/net/tun`, adds `NET_ADMIN`, mounts instance-owned storage, imports the local ISO as `/boot.iso`, and mounts `oem/` read-only. Commands are executed as fixed argument arrays without interpolating paths through a shell.

## Source map

- `src/` — React/TypeScript desktop interface.
- `src-tauri/src/app.rs` — Tauri command boundary, cancellation registry, and per-instance operation isolation.
- `src-tauri/src/storage.rs` — validation and transactional imports.
- `src-tauri/src/docker.rs` — host checks, generated Compose, ports, and lifecycle.
- `src-tauri/src/snapshots.rs` — cold archive lifecycle and safe restore.
- `build/Dockerfile` — reproducible native tests and Linux bundles.

## Repository safety

VM state and generated output are deliberately excluded from source control. In particular, `instances/`, `artifacts/`, `node_modules/`, `dist/`, Rust targets, ISO/MSIX media, virtual-disk formats, credential files, and snapshot archives are ignored. Packaged `.deb` and AppImage builds should be attached to GitHub Releases rather than committed to repository history.

Before committing, run:

```bash
./scripts/check-repository.sh
```

The same check runs in GitHub Actions and rejects tracked runtime data, installer or VM media, credential-bearing files, recognizable secrets, and individual files larger than 10 MiB.

## Validation commands

```bash
npm test
npm run build:web
npm audit
./scripts/check-repository.sh
./scripts/test-container.sh
```

`scripts/check-rust-types.sh` is also available for contributors who have installed a project-local Rust toolchain under `toolchains/`; it performs a no-link desktop type check when host GTK development headers are absent.
