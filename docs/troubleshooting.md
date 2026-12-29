# Troubleshooting

Symptoms first seen from the outside, with the safe fix for each. For deeper
context see [cloudflare.md](cloudflare.md), [device.md](device.md) and
[architecture.md](architecture.md).

## Missing endpoint or profile

- Device CLI reports missing endpoint/token: run `init` in the device and set
  `api_url` plus the two Access secrets in the private `.env`
  ([device.md](device.md)). `doctor` reports exactly which check fails.
- Deployment tooling rejects the profile: `deploy/profile.json` is missing or
  invalid. Copy the shape from `tests/fixtures/deployment-valid.json` (synthetic
  values) and validate with `node tools/deploy.mjs check --profile ...` —
  `check` writes nothing.

## Access 401/403

- A browser session inside the Allow policy can still get 401/403: strict mode
  requires the signed assertion on every request. Never disable strict mode or
  add a Bypass policy as a fix.
- Devices get 401/403 when their service token is expired, disabled or rotated:
  renew or rotate the token in the dashboard, then update only that device's
  `.env`.
- Still failing: check the origin hostname, `issuer`/`audience` in the profile,
  clock skew (30-second tolerance) and JWKS reachability
  (`<issuer>/cdn-cgi/access/certs`), in that order
  ([cloudflare.md](cloudflare.md)).

## Offline or sign-in banner

- "You're offline": the dashboard's service worker is showing the board saved on
  this device. Edits won't save. The page re-reads the board and reconnects live
  updates as soon as the browser reports it is back online.
- "Your sign-in has expired": a read met the Access login redirect, a 401 or a
  403, so the service worker cleared its cache. Choose Sign in again to reload
  through Access.
- A stale page after a deploy: the service worker serves the cached page first
  and refreshes it in the background, so the next reload shows the new version.
- The HTML page frame shows "Open this page from its job in the dashboard.": a service worker from before the walkthrough fix still controls the page and re-fetches it without its frame header. Close and reopen the installed app, or reload the tab, then choose Show again. Safari and iOS before 16.4 send no frame header at all, so update the device.

## Pull or sync fails

- "the Worker returned no ETag" for a job with walkthrough.html: the deployed Worker predates the no-transform fix, so Cloudflare's edge rewrote the HTML and dropped its ETag. Deploy the current Worker, then pull again.
- "CERTIFICATE_VERIFY_FAILED": the factory binary found no CA bundle. On macOS the runtime retries with /etc/ssl/cert.pem unless SSL_CERT_FILE or SSL_CERT_DIR is set. Elsewhere, set SSL_CERT_FILE to your system CA bundle, for example /etc/ssl/certs/ca-certificates.crt on Ubuntu, then rerun.

## Occupied ports

Local tests bind `127.0.0.1:8220`/`8221`/`8222` or owned ephemeral ports. Stop only the
process you own that holds the port; never kill another operator's or job's
service. A stuck owned process can be found with `lsof -i :8220` and restarted
afterwards.

## Browser provisioning failures

`test:browser` needs the explicitly provisioned Chrome for Testing:
`node tests/browser/provision.mjs`. If provisioning fails, check network access
to the Chrome for Testing download and disk space in the ignored
`.context/browser` cache; re-run provisioning rather than deleting the cache by
hand.

## Backlog rewrites refused with 400

- `backlog contains control characters on line N` means line N of the backlog being saved holds a refused character. When it is not a line you just added, the stored `backlog.md` already holds it, so every rewrite carries it and fails.
- Pause every backlog writer: pickup schedules on each host and open dashboards.
- Download it with `node_modules/.bin/wrangler r2 object get <bucket>/backlog.md --remote --file backlog.md`, and see the character with `sed -n 'Np' backlog.md | cat -v`.
- Delete the character or the whole line, then upload with `node_modules/.bin/wrangler r2 object put <bucket>/backlog.md --remote --file backlog.md --content-type text/markdown`.
- This write skips the Worker's version check and sends no live update. Open dashboards show the new file on their next read. Resume the writers afterwards.

## Low disk space

- `factory start`, `factory worktree` and `factory pre-review` exit 10 when less than 5 GiB is free on the disk that holds the factory home. They delete nothing.
- The message lists merged job worktrees. `factory cleanup <project>/<id>` removes one, and keeps it if it has uncommitted changes.
- `factory cleanup --all` removes the worktrees of all merged and closed jobs on this host, and saves uncommitted changes as patches first. The patch leaves out untracked files under `.context/` and gitignored files, and cleanup deletes them. It also removes the temp folder, `factory-<slug>-<job-id>` under the system temp root, of every merged, closed or done job whose worktree is gone.
- `disk check skipped: ...` means the free space could not be read, so the command went on without the check.
- The check reads one disk. In WSL, also check the Windows drive that holds the virtual disk. A temp folder or `CARGO_TARGET_DIR` on another disk is not checked.

## Exit-6 sync conflicts

Exit 6 means another owner, drift, a conflict or an unsafe path was found — the
sync stopped on purpose. Compare the retained local and remote copies, merge or
select explicitly, then delete only the reconciled conflict copy and push
([device.md](device.md) "Exit recovery"). Never force a claim or branch, never
take over another device's claim, and never delete drafts or baselines to make
an error disappear.
