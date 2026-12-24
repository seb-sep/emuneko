# Library Sync

`emuneko sync` keeps the library in an S3-compatible bucket (Cloudflare R2, AWS
S3, or anything else that speaks the S3 API), so the same games, saves, and
snapshots are on every machine. It runs only when asked (`emuneko sync` or `s`
in the launcher); nothing syncs in the background.

```toml
# ~/.emuneko/config.toml
[sync]
endpoint = "https://<account-id>.r2.cloudflarestorage.com"
bucket = "emuneko"
prefix = ""       # objects are <prefix>/roms/<console>/<game>/<file>
region = "auto"   # R2; other stores want their own, such as "us-east-1"
```

## Credentials

The access key never goes in the config. `credentials` in `[sync]` says where it
comes from, and `EMUNEKO_SYNC_ACCESS_KEY_ID` / `EMUNEKO_SYNC_SECRET_ACCESS_KEY`
in the environment win over all of it:

- **`credentials = "file"`** (the default) reads `~/.emuneko/credentials.toml`
  (keep it `chmod 600`):

  ```toml
  [sync]
  access_key_id = "..."
  secret_access_key = "..."
  ```
- **`credentials = "command"`** runs `credentials_command` and reads the key
  from what it prints. The format is the AWS CLI's `credential_process` JSON:
  `{"Version": 1, "AccessKeyId", "SecretAccessKey"}`, with an optional
  `"SessionToken"` and `"Expiration"`. So the key can live in the Keychain,
  1Password, an AWS CLI profile
  (`aws configure export-credentials --profile r2 --format process`) or anything
  else with a CLI. Keys with an `Expiration` are fetched again two minutes
  before they run out, mid-sync if need be.
- **`credentials = "wrangler"`** is for R2, with no key stored anywhere:

  ```toml
  [sync]
  endpoint = "https://<account-id>.r2.cloudflarestorage.com"
  bucket = "emuneko"
  credentials = "wrangler"
  r2_token_id = "<access-key-id>"   # of an R2 token for the bucket; its secret isn't needed
  # wrangler = "npx wrangler"       # if it isn't on PATH
  ```

  After a one-time `wrangler login`, each sync runs `wrangler auth token --json`
  for your Cloudflare login and sends it to Cloudflare's
  [temporary credentials API](https://developers.cloudflare.com/api/resources/r2/subresources/temporary_credentials/methods/create/).
  Cloudflare answers with an hour's key, cut from that R2 token, limited to
  read and write under `<prefix>/roms/` in the bucket. The account comes from
  the endpoint. Tested against R2 with a plain `wrangler login` (OAuth):
  Cloudflare takes it, though its docs only show an API token. The R2 token is
  made once in the dashboard (R2 > Manage API Tokens > Create User API token,
  Object Read & Write, specific buckets); a `wrangler login` can't create one.
  If Cloudflare ever refuses the login, the error says so, and setting
  `CLOUDFLARE_API_TOKEN` to the R2 token's value makes wrangler hand that over
  instead (but then that value is a secret to keep somewhere).

  R2 refuses a session token in a listing's query string, so the listing is
  signed in an `Authorization` header and everything else with presigned URLs.

## Running sync

```sh
emuneko sync --dry-run          # show what would be copied, copy nothing
emuneko sync                    # copy both ways
emuneko sync --prefer local     # ...settling conflicts with the copies here (or remote)
```

## How it works

Everything under the per-game folders is synced: ROMs, `.sav` files, snapshots,
and `game.toml`. Hidden files and `.tmp` files are not. Each file is compared by
MD5, which is also a single-PUT object's ETag on R2 and S3, so the bucket is
never downloaded just to compare. `~/.emuneko/sync.json` is the base: what each
file was at the last sync, nested by console and game. Against it:

- If only one side changed a file since the last sync, that side's copy is
  copied over.
- If both changed it to the same content, it's recorded as synced.
- If both changed it differently, it's a conflict. Nothing at all is copied, the
  conflicts are listed and the command exits 1. Rerun it with `--prefer local`
  or `--prefer remote`.
- A file on only one side gets copied to the other. Deletions propagate via
  in-place sentinel tombstones (with tombstone garbage collection during sync).

Uploads are conditional (`If-None-Match: *` for new files, `If-Match` on the
last known ETag otherwise), so another machine's write between the listing and
the upload fails the upload instead of being overwritten. They carry
`Content-MD5`, so a corrupted upload is refused. Downloads are checked against
the ETag and written atomically, and a download is refused if the local file
changed after the plan was made (a game still running, say). An upload sends the
file as it is at that moment and records exactly that. `sync.json` is stamped
with the bucket's URL. Pointed at a different bucket or prefix, it starts over
and treats matching files as synced, rather than reading every file missing from
the new bucket as deleted there.

Not every "S3-compatible" store supports all of this, so the first sync with a
bucket checks first. That's when `sync.json` is missing, or is stamped with
another endpoint, bucket or prefix than the config's. It runs the conditional
writes, the MD5 ETag and the `Content-MD5` check against a scratch object under
`roms/.emuneko-check/`, which sync never lists, then deletes the object, so the
access key needs delete permission too. If the conditional writes don't hold, it
refuses to sync, because machines could overwrite each other's saves. The other
two only warn. Later syncs with the same bucket skip the check, and a dry run
doesn't check, since it writes nothing.

Requests are SigV4-signed and path-style (`<endpoint>/<bucket>/<key>`), which
R2, S3, MinIO, Garage, Ceph and the like all accept. Listings are read
leniently: some stores leave out ETags, and those objects get a HEAD instead.
The engine (`emuneko_core::sync`) is pure: it plans against `Files` and `Remote`
traits and has no I/O of its own, so the browser app can sync through the same
code later.
