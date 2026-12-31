# keldstone-storage

Object storage for Keldstone applications: safe keys, local and in-memory
drivers, optional OpenDAL drivers for cloud services, streaming put/get,
time-limited signed upload/download tokens, and optional raw upload/download
routes.

The storage handle is cloneable and driver-agnostic. Applications select a
driver and own credentials, buckets, retention, and public-serving policy.

## Cargo features

| Feature | Adds |
| --- | --- |
| `memory` (default) | `MemoryStorage`. |
| `local` (default) | `LocalStorage` rooted at a canonical directory. |
| `opendal` | `OpenDalStorage`, an OpenDAL in-memory driver, and streaming/presign dispatch. |
| `opendal-cloud` | OpenDAL S3-compatible, GCS, and Azure Blob builders. |
| `signed-upload` | HMAC-SHA256 `sign_upload`/`verify_upload` and `sign_download`/`verify_download` helpers. |
| `upload-route` | `upload_route::SignedUploadHandler`; implies `signed-upload`. |
| `download-route` | `SignedDownloadHandler`; implies `signed-upload`. |
| `fuzz` | Internal fuzz-target entry points for key/prefix validation; not for production use. |

## Quick start

```rust
use keldstone_storage::Storage;

let storage = Storage::memory();
storage.put("avatars/ada.txt", "hello").await?;

let bytes = storage.get("avatars/ada.txt").await?;
let meta = storage.head("avatars/ada.txt").await?;
let listing = storage.list("avatars/").await?;

storage.delete("avatars/ada.txt").await?;
```

Use `Storage::local(root)` for a filesystem driver. `Storage::new(backend)`
wraps an application `StorageBackend` implementation. `Storage` exposes
`put`, `get`, `head`, `delete`, `list`, `put_stream`, `get_stream`,
`presign_read`, and `presign_write`.

## Key API and drivers

- Keys are validated before dispatch: empty, absolute, trailing-slash,
  traversal, backslash, control-character, overly long (over 1,024 bytes), and
  non-normal components are rejected. The local driver also checks that
  parents stay under the configured root.
- `MemoryStorage` and `LocalStorage` support streaming put/get. They do not
  advertise presigned URLs; `presign_read`/`presign_write` return unsupported.
- `OpenDalStorage` wraps an `opendal::Operator`; `.memory()`, `.s3(...)`,
  `.gcs(...)`, and `.azblob(...)` builders are feature-gated as shown above.
  Cloud builders take credentials from the caller; the crate does not load
  them from configuration or a secret manager.
- `StorageBackend` lets an application plug in another provider. Default
  streaming and presign methods return `StorageError::unsupported` until
  implemented.

## Signed direct access

The `signed-upload` feature provides v2 bearer tokens whose key and
content-type fields are base64url-encoded and whose policy is signed with
HMAC-SHA256 (lowercase hex). An upload token binds the object key, expiry,
maximum byte size, and content type; a download token binds key, expiry, and
content type.

```rust
use std::time::{SystemTime, UNIX_EPOCH};

use keldstone_storage::signed_upload::sign_upload;

let expires = SystemTime::now()
    .duration_since(UNIX_EPOCH)?
    .as_secs()
    + 300;
let token = sign_upload(
    b"upload-secret",
    "uploads/a.txt",
    expires,
    1024,
    "text/plain",
);
```

`verify_upload` and `verify_download` reject malformed, tampered, and expired
tokens. Expiry is enforced against Unix time; there is no revocation list, so
use short lifetimes and rotate the signing secret to invalidate outstanding
tokens. Treat tokens as secrets: anyone holding one can perform the bound
operation until it expires, and the secret must never be logged.

With `upload-route`, mount `upload_route::SignedUploadHandler` as a raw route.
It validates `x-keldstone-upload-token`, expiry, size, and content type before
storing the buffered request body; `with_on_upload` runs an async hook after a
successful store, for example to enqueue processing. With `download-route`,
`SignedDownloadHandler` serves `x-keldstone-download-token` downloads, sets the
token's content type, and supports single-range requests. Every download
response sets `X-Content-Type-Options: nosniff`; successful responses use
`Content-Disposition: attachment` and `Cache-Control: private, no-store` so
application-supplied active content cannot render inline or be shared-cached.
Missing objects return `404 Not Found`.

## Guarantees and limits

- Tokens are stateless and not encrypted. They carry the signed policy in
  readable form, so do not put secrets in keys or content types.
- Signed uploads through the handler are buffered and bounded by the token and
  the request-body limit; use provider presigning for large direct-to-cloud
  uploads.
- Local/memory drivers support only the operations listed above; presign and
  other driver capabilities are explicit errors, never silent fallbacks.
- The OpenDAL cloud feature is a driver surface, not a bucket provisioner. The
  application owns credentials, endpoints, IAM, lifecycle rules, tiering,
  encryption, virus scanning, and public CDN policy.
- Error messages are short and do not expose provider internals. The crate does
  not log object bytes, tokens, or secrets.
- Content type is metadata supplied by the application/token; this crate does
  not inspect or transcode uploaded data.

## Documentation

- [Object storage](../../docs/integrations.md#object-storage) and
  [batteries capability map](../../docs/batteries.md).
- [Limitations and non-goals](../../docs/limitations.md).
- [Rust framework guide](../../docs/framework.md) for raw routes and request
  limits.
- Canonical guides: [framework](../../docs/framework.md), [integrations](../../docs/integrations.md), [batteries](../../docs/batteries.md), [recipes](../../docs/recipes.md), and [limitations](../../docs/limitations.md).

## Related crates

- [`keldstone-jobs`](../keldstone-jobs) — post-upload processing jobs.
- [`keldstone`](../keldstone) — raw routes and application wiring.
- [`keldstone-testkit`](../keldstone-testkit) — storage test helpers.
