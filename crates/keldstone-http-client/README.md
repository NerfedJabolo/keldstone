# keldstone-http-client

Optional outbound HTTP client for service-to-service calls.

```rust
use keldstone_http_client::HttpClient;

let client = HttpClient::builder()
    .base_url("https://api.example.com")?
    .timeout(std::time::Duration::from_secs(5))
    .build()?;
let response = client.get("/users").send().await?;
```

The client is buffered-first, bounds response bodies, retries only idempotent
requests, and avoids putting credentials or bodies in error messages.
