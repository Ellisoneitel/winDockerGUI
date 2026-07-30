# Security model

## Scope and trust assumptions

The demo assumes one administrator-controlled Linux server and one untrusted tester per Windows VM. Testers may have local administrator rights inside their assigned Windows guest because the product is intended for capability testing. They are untrusted relative to:

- the Linux host;
- Docker and the control plane;
- other VMs;
- the physical LAN and private services;
- other testers' workspace links and snapshots.

Linux root, Docker authority, WinDocker administrators, the controller image, the network guard, ingress, Guacamole, and Cloudflare Access are part of the trusted computing base.

The controller uses a restricted Docker socket proxy instead of mounting `/var/run/docker.sock` directly. The controller still needs container, image, network, and volume mutations to manage VMs. A compromise can therefore become host-impacting despite API filtering. This deployment should run on a dedicated VM host in production, not beside unrelated sensitive workloads. The namespacing in this demo prevents routine collisions; it is not a hard security boundary against a compromised controller.

## Public identity boundary

Cloudflare Access protects both public hostnames. The demo uses one-time PIN email authentication and exact email-address Allow lists, not a shared domain suffix. In manage mode, the administrator policy is derived from active local administrators; the VM-access policy is their union with enabled, unexpired assignment emails. Application authorization remains narrower and VM-specific.

Access is necessary but not the application's only identity check. For every protected request, the controller:

1. accepts the request only through an explicitly configured public hostname and trusted reverse-proxy source network;
2. reads `Cf-Access-Jwt-Assertion`;
3. retrieves the current and previous signing keys from the configured Cloudflare team JWKS endpoint;
4. verifies RS256, key ID, signature, expiry, issuer, and the hostname-specific audience tag;
5. requires a syntactically valid normalized email claim;
6. rejects an existing application session if its recorded Cloudflare subject/email no longer match the verified request.

Signing keys are cached for one hour and refreshed from the JWKS endpoint. The key is never hard-coded. The two Access applications use distinct audience tags, preventing a tester-host token from being replayed against the administrator host.

The application then applies its own authorization:

- an administrator email must match an active local administrator account and its password;
- a tester must use the current VM-specific public ID, username, and password;
- the verified Access email must exactly match that VM's assigned email;
- an active local administrator may enter a tester workspace as an explicit recorded override.

Cloudflare's recommended origin pattern is to validate the JWT rather than trust an identity header. See [Validate JWTs](https://developers.cloudflare.com/cloudflare-one/access-controls/applications/http-apps/authorization-cookie/validating-json/).

## LAN fallback

`https://10.0.0.148:8443` is an administrator-only recovery path on the same physical LAN. It does not require a Cloudflare token, but requests must originate from a configured LAN CIDR after trusted-proxy processing. Fellow routes and workspace login are rejected on this surface.

The bootstrap script creates a self-signed certificate for this address. A browser warning is expected during the demo. This exception is not appropriate for an internet-facing listener. Port `8443` binds only to the configured host address; Compose publishes neither `80` nor `443`.

## Application accounts and sessions

- Administrator, workspace, and generated temporary passwords are hashed with Argon2id.
- The bootstrap administrator must change the temporary password before any administrator API other than session/logout/password change is allowed.
- New administrator accounts receive a one-time generated password and must change it.
- The last active administrator cannot be deactivated.
- Workspace password rotation replaces the public ID and password and revokes old tester sessions.
- Application session tokens are random and stored only as SHA-256 hashes.
- Cookies are `Secure`, `HttpOnly`, and same-site restricted. State-changing requests additionally require the matching `X-WinDocker-CSRF` token.
- Authentication failures are throttled per source and account/workspace.
- API responses use `Cache-Control: no-store`.
- The server demo uses 30-day application sessions to match the selected one-month Access demo period. Assignment expiration remains independently configurable and defaults to unlimited.

The demo intentionally has one equal administrator role rather than granular RBAC. Adding an administrator grants full fleet, media, credential, snapshot, and assignment authority.

## Cloudflare policy-management boundary

Policy synchronization is disabled by default and supports a read-only Observe stage before Manage. The controller receives one Account-scoped token with only `Access: Apps and Policies: Edit`; it does not receive DNS, Tunnel, zone, billing, member, or general account-edit authority. The policy token is root-owned mode `0600` below the data root and is read from a file, never placed in Compose environment values.

Automatic ownership is deliberately narrow. The controller discovers the two configured hostnames, validates their audience values when present, requires exactly one distinct exact-email Allow policy on each application, rejects extra attached policies, non-empty Exclude/Require, and every non-email selector, and refuses a reusable policy attached to multiple applications. On first adoption, every current policy member must already exist in local desired state. It saves both original JSON policy bodies before writing, updates VM access before administrator access, and reads both back before reporting Synced.

After adoption, application/policy IDs and structural fingerprints are pinned. Name/email drift is reconciled; structural drift or an unexpected ID pauses writes. Retryable failures use bounded backoff. A local administrator or assignment mutation and its durable pending marker share one SQLite transaction, so the UI cannot report a local change without tracking the unsynchronized edge work.

Revocation is fail-safe at the application layer: local authorization and local sessions are removed before Cloudflare is contacted. Existing Cloudflare Access sessions are not revoked by the reconciler. This means edge access may temporarily reach the application shell during an outage, but the revoked administrator/workspace cannot authenticate locally.

## Windows and desktop credentials

The generated local Windows account is `winDocker`. Its password must be reversible so the controller can provide automatic RDP login. The database stores it with XChaCha20-Poly1305 under a 256-bit server master key and binds ciphertext to instance/revision metadata as authenticated data.

An administrator must re-enter their current application password before the UI reveals Windows credentials. Reveal events are audited. A mode-`0600` `credentials.env` is still materialized in the instance directory for the dispatcher workload. Host root and Docker authority can access it; that is an explicit trust assumption.

The server master key must remain stable. Losing it prevents automatic login to existing disks. Changing it without a deliberate credential migration is unsupported.

Guacamole receives a 60-second JSON authentication object signed with HMAC-SHA-256 and encrypted with AES-128-CBC using a separate secret, following the [Apache Guacamole JSON authentication format](https://guacamole.apache.org/doc/gug/json-auth.html). Guacamole does not persist these credentials.

Browser desktop policy is:

- TLS-encrypted RDP for tester and normal administrator access. The guest endpoint is reachable only through its private relay; Guacamole is forced to TLS because the unattended Windows image does not require NLA;
- VNC only for administrator installation/recovery;
- automatic display resize;
- drive redirection, upload, and download disabled;
- bidirectional text clipboard disabled unless both administrator policy and the tester's current checkbox allow it.

A clipboard change applies to the next connection/reconnect. It does not change an already established Guacamole session in place.

## Assignment and presence authorization

A workspace link is assigned to exactly one verified email. Creating an assignment before the VM is Ready is blocked. An administrator can override this only with a non-empty reason; actor, time, and reason are retained and audited.

Presence heartbeats expire after 45 seconds. An active tester workspace or desktop requires explicit administrator acknowledgement before disruptive actions. This reduces accidental interruption, but presence is advisory and can disappear because of sleep, connectivity loss, or a closed tab. It must not be treated as a security lock or proof that data is safe.

## Snapshot authorization

Testers see:

- their personal snapshots for the assigned VM;
- administrator-protected snapshots explicitly marked visible to that workspace.

They can rename/delete only their own unprotected snapshots. The protected readiness baseline cannot be unprotected or deleted while it defines the VM's Ready state. A tester cannot exceed the configured count or byte quota. The default is three snapshots.

Restore performs digest and archive-path validation and stays stopped after completion. Undo is scoped to the most recent applicable transactional restore. These controls protect local workflow integrity; the archives remain on the same host and do not constitute off-host backup.

## Media trust boundary

The browser cannot add, replace, rename, or delete media. An operator stages top-level `.iso` and `.msix` files on the Linux host. The staging helper:

- preserves original filenames;
- rejects symlinks and non-regular entries;
- refuses overwrite;
- enforces the fixed 100 GB free-space reserve;
- copies with reflink support when available;
- makes the staged files read-only.

The controller scans only supported extensions, computes SHA-256, and stores a derived index. The media root is mounted read-only. The selected ISO is central and is not copied into the guest. The selected package is copied once to instance storage and exposed under `C:\OEM\Payload`; no script installs or executes it.

Operator-supplied Windows media and packages are trusted inputs to the guest, not the Linux host. Their authenticity should be verified out of band before staging.

## Guest network isolation

No guest service is published on a Linux host port. A Windows container joins one namespaced per-VM bridge. Reduced-capability TCP relays join that bridge plus the internal streaming network. Neither the Windows guest nor relay joins the controller or Docker-socket networks.

The host network guard maintains dedicated generation-swapped IPv4 and IPv6 chains for `w21*` interfaces and rejects:

- the Linux bridge gateway and host input;
- loopback and unspecified destinations;
- RFC 1918 private networks;
- carrier-grade NAT (`100.64.0.0/10`);
- IPv4 link-local;
- multicast and reserved destinations;
- cross-VM and Docker/control networks.

Same-bridge traffic is allowed only for a VM and its relays. Public IPv4 internet remains available. VM networks disable IPv6; any IPv6 traffic detected on a managed bridge is rejected until an equivalent deliberate IPv6 policy exists.

Rules are reinstated continuously without a periodic flush window. Health checks verify both forwarding and Linux-host input hooks. The controller blocks Start/Restart when the guard is unhealthy and attempts to stop running managed VMs if health is lost. Never bypass this check to make a VM start.

The network guard mutates host firewall state and is the only demo component with `NET_ADMIN`. Review its generated chains on the actual server before deploying. Its `WD21DEMO` prefix and `w21` interface pattern are specifically intended to avoid existing deployments.

## Ingress and image supply chain

Cloudflare Tunnel is outbound-only and sends traffic to Traefik's internal HTTP entrypoint. Public traffic receives trusted TLS at Cloudflare; no host port `443` is required. Traefik separately terminates self-signed TLS on the LAN fallback and correctly proxies Guacamole WebSockets.

Ingress uses a separate read-only Docker socket proxy. The controller, guard, Guacamole, socket proxies, Traefik, and cloudflared images are version/digest pinned in Compose so updates are reviewed rather than silently pulled by tag alone. Locally built controller and network-guard images must be rebuilt from the reviewed branch.

## Secret handling

`deploy/.env`, `deploy/certs/`, the database, instance tree, central media directory, policy token, and policy backups are ignored or external to Git. The bootstrap file is mode `0600`; secrets and policy backups must not be pasted into tickets or shell transcripts.

After first password change, remove `WINDOCKER_BOOTSTRAP_PASSWORD` from `.env` and recreate only the controller. The stored password hash remains. Do not rotate the master key or Guacamole secret as part of this cleanup.

The tunnel token authorizes the connector and must be rotated in Cloudflare if exposed. The separate policy API token authorizes reads/writes to Access applications and policies and must be revoked/rotated if exposed. Cloudflare audience tags and Account ID are identifiers rather than passwords, but they should still be configuration, not hard-coded application behavior.

## Audit scope

The logical audit log records authentication outcomes, administrator changes, readiness overrides, credential reveals, media rescans, assignments, lifecycle mutations, snapshot actions, restore/undo, desktop launches, Cloudflare discovery/retry requests, and policy synchronization outcomes. It includes the verified email where available.

Audit details exclude plaintext passwords, session tokens, master keys, tunnel tokens, and encrypted Guacamole payloads. Application logs and Docker logs remain operational artifacts with host-admin visibility.

## Deliberate demo limitations

- No organization identity provider, SCIM lifecycle, groups, or granular administrator RBAC.
- No multi-host isolation or scheduler.
- No high availability or replicated database.
- No automated/off-host backup system. Snapshots are not backups.
- Self-signed local fallback.
- Presence is best effort.
- Socket-proxy filtering does not make a multi-tenant Docker daemon a strong isolation boundary.
- Exact-email Allow policies and the one-month Access session are acceptable demo choices, not universal production defaults.

A production rollout should add a dedicated host or cluster boundary, organization SSO/MFA, short role-appropriate sessions, external secret management, off-host encrypted backups with restore drills, centralized audit export, monitoring/alerting, and a formal patch process.
