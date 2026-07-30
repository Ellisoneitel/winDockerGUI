# Cloudflare Access policy synchronization

WinDocker can reconcile its local administrator and VM-assignment records into the two existing Cloudflare Access Allow policies. It does not create applications, policies, DNS records, tunnels, or per-VM routes.

The desired sets are deterministic:

```text
administrator policy = every active WinDocker administrator
VM-access policy      = every active administrator
                        plus every enabled, unexpired VM assignment email
```

Local authorization remains authoritative inside the application. A policy update never grants a VM by itself, and assignment revocation disables local access and deletes local sessions before the asynchronous edge removal is attempted. Existing Cloudflare sessions are not revoked automatically.

## Required existing topology

Before enabling synchronization, retain exactly the two self-hosted Access applications described in [Cloudflare demo setup](cloudflare-demo.md):

- `admin-vms.ellisoneitel.com`, with exactly one attached Allow policy whose Include rules are exact individual emails;
- `vms.ellisoneitel.com`, with exactly one different attached Allow policy whose Include rules are exact individual emails.

Do not leave any additional Allow, Bypass, or Deny policy attached to either application. The selected policies may be application-specific or reusable, but a reusable policy must not be attached to more than one application. `Exclude` and `Require` must be empty on a managed policy. Selectors such as Everyone, email domain, group, service token, certificate, IP range, login method, or an Access group cause synchronization to pause without writing.

The initial policy names may remain `emails`. At adoption, WinDocker renames them to:

- `WinDocker managed administrators`;
- `WinDocker managed VM access`.

## Create the least-privilege API token

In the Cloudflare dashboard, open **My Profile > API Tokens**, choose **Create Token > Create Custom Token**, and configure:

| Setting | Value |
|---|---|
| Permissions | `Account` / `Access: Apps and Policies` / `Edit` |
| Account Resources | `Include` / `Specific account` / the account that owns both Access applications |
| Zone Resources | None; remove any zone permission row |
| Client IP filtering | Optional; use only a stable, known server egress address |
| TTL | Optional; if set, schedule rotation before expiry |

Do not grant DNS, Tunnel, Workers, zone, billing, member, or general account-edit permissions. The same Access permission covers the application/policy reads and the two policy updates used by the reconciler. Record the 32-character Cloudflare Account ID separately.

The policy token is different from the remotely managed Tunnel token. Never put the policy token in `deploy/.env`, a Compose environment value, a command-line argument, Git, chat, or a screenshot.

## Install without contacting Cloudflare

From the repository root:

```bash
sudo ./deploy/install-cloudflare-policy-token.sh
```

The helper prompts for the Account ID, initial mode, and token. Choose the default `observe` mode first. It writes the token to:

```text
/var/lib/windocker-v21-demo/secrets/cloudflare-access-policy-token
```

The directory is root-only (`0700`) and the token is root-owned (`0600`). The helper updates only the non-secret account/mode fields in `deploy/.env`. It performs no network request and starts/restarts no container.

Run preflight afterward:

```bash
sudo ./deploy/preflight-server-demo.sh
```

Preflight validates the mode, Account ID, token type/owner/mode, and Compose model without displaying the token.

## Adopt safely in two stages

First ensure every email already present in either Cloudflare policy exists in local desired state. Current administrator-policy emails must be active local administrators. Current VM-policy emails must be active local administrators or enabled/unexpired VM assignments. This prevents first adoption from silently removing an address that exists only at Cloudflare.

Recreate only the controller to apply `observe` mode; running guests and the rest of the stack remain in place:

```bash
docker compose --env-file deploy/.env -f deploy/compose.yaml up -d --no-deps --build controller
```

In **Administrators > Cloudflare Access synchronization**:

1. confirm mode is `observe`;
2. select **Test without writes**;
3. verify the two hostnames, application IDs, chosen policy IDs, additions, removals, and warnings;
4. correct local accounts/assignments or Cloudflare policy shape until the preview says both policies are safe.

Observe mode verifies the token and topology periodically but never updates a policy. It records observed IDs, desired membership hashes, counts, drift, errors, and retry state.

Only after that review, change this one line in `deploy/.env`:

```dotenv
WINDOCKER_CF_SYNC_MODE='manage'
```

Then recreate only the controller with the same command. The first manage pass:

1. verifies the account-owned token;
2. discovers each application by exact hostname and validates its audience when Cloudflare returns one;
3. selects one exact-email Allow policy per application;
4. refuses ambiguous, shared, or structurally unsafe policies;
5. writes root-only JSON backups of both original policies;
6. updates the VM-access policy first, then the administrator policy;
7. reads both policies back and marks the operation Synced only on an exact match;
8. pins application IDs, policy IDs/types, and structural fingerprints in SQLite.

Backups are stored below `WINDOCKER_DATA_ROOT/cloudflare-policy-backups`. They contain email addresses and are operational recovery material, not source files.

## Runtime behavior

Administrator creation/activation/deactivation and assignment create/rotate/revoke operations commit local state and a durable pending marker in one SQLite transaction. The controller wakes the reconciler immediately and also checks periodically (60 seconds by default). Assignment expiry is detected by the periodic pass.

Transient network errors, rate limits, and Cloudflare 5xx responses retry with bounded exponential backoff and respect a numeric `Retry-After`. Authentication errors, ambiguous discovery, unsafe selectors, changed application/policy IDs, shared reusable policies, and post-adoption structural drift pause writes for administrator review.

The UI uses these states:

- `Synced`: Cloudflare was read back with the desired membership;
- `Pending` or `Syncing`: local state is committed but the edge result is not yet verified;
- `Observing`: read-only mode is healthy;
- `Paused`: a safety invariant or non-transient API error requires review;
- `Retrying`: a retryable failure is queued with bounded backoff;
- `Manual`: automation is disabled.

Do not share newly generated credentials until their status is Synced. Revocation is safe to perform even when Cloudflare is unavailable because local login is denied immediately; the UI continues to show the pending edge removal.

## Disable, recover, and rotate

To stop all API reads/writes, set `WINDOCKER_CF_SYNC_MODE='disabled'` and recreate only the controller. This does not change either current Cloudflare policy.

If a manage write must be reversed, disable synchronization first, inspect the newest two root-only JSON backups, and restore the reviewed policy bodies through a deliberate Cloudflare administrator procedure. Do not blindly replay a backup after local membership has changed.

To rotate the API token, run `install-cloudflare-policy-token.sh` again, choose `observe`, recreate only the controller, test without writes, then return to manage mode. Delete/revoke the old token in Cloudflare after the replacement is verified.

The audit log records successful tests, requested retries, successful reconciliations, and failures without recording the token or plaintext credentials.
