# rustify-webhook

Inbound HMAC-SHA256 webhook verification for Rustify.

```rust
use rustify_webhook::WebhookVerifier;

app.layer(
    WebhookVerifier::new(secret)
        .header("x-rustify-signature")
        .timestamp_header("x-rustify-timestamp")
        .tolerance(std::time::Duration::from_secs(300)),
);
```

Signatures accept `sha256=<hex>` or bare hex and use the existing
`x-rustify-signature` convention. Without a timestamp header the signed message
is the body. With a timestamp header the signed message is
`"{timestamp}.{body}"` (use `timestamped_signature(secret, timestamp, body)`),
which prevents replacing the timestamp on a captured signature. The verifier
enforces the tolerance, bounds its in-memory replay cache (default 4,096
entries, configurable with `max_seen`), and inserts a `VerifiedWebhook`
extension.
