# ADR 0040: Object storage and direct uploads

- Status: Accepted (Wave D complete)
- Date: 2026-12-27
- Scope: Wave D of the post-1.0 application capability expansion

## Decisions

1. Storage keys are validated before every operation: empty/absolute/trailing
   slash keys, NUL/backslash, `..`, and non-normal path components are
   rejected. Local drivers canonicalize the root and verify writable parents
   stay inside it.
2. Local and in-memory drivers implement put/get/head/delete/list and bounded
   entries. Streaming `put_stream`/`get_stream` are implemented for
   local/memory/OpenDAL drivers. The optional OpenDAL driver covers
   S3-compatible, GCS, and Azure Blob services (`opendal-cloud`) with
   provider presign read/write via `Storage::presign_read`/`presign_write`.
3. Signed local-upload tokens bind key, expiry, max bytes, and content type
   with HMAC-SHA256. `SignedUploadHandler` verifies the token header, expiry,
   size limit, and content type, then stores the buffered body on an
   app-owned raw route and can run an async post-upload hook. Independent
   download tokens power `SignedDownloadHandler`, including single-range
   responses. Cloud drivers use provider presigned read/write.
4. No media transcoding, thumbnails, virus scanning, or CDN management is part
   of this capability.

## Current implementation

- `keldstone-storage` local/memory drivers, key validation, signed-upload token
  helper (base64url v2 tokens, expiry enforced on verification), signed direct
  upload raw handler, streaming put/get, and focused
  tests. `opendal`/`opendal-cloud` drivers add streaming and S3/GCS/Azure Blob
  presigned access; S3 presigning is tested without network.
- `SignedDownloadHandler` serves signed downloads with content type, expiry,
  single-range `206`/`416` handling, and `404` for missing objects. Every
  response sets `X-Content-Type-Options: nosniff`; successful responses force
  `Content-Disposition: attachment` and `Cache-Control: private, no-store` so
  application-supplied active content cannot render inline or be shared
  cached. Tests cover full and partial reads plus these headers.
- `SignedUploadHandler::with_on_upload` runs an app-supplied async hook after a
  successful store (for enqueueing processing jobs); tests verify the hook.
