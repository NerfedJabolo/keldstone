# keldstone-client

Fetch runtime and TypeScript client generator for Keldstone contract manifests.

```sh
cargo run -p keldstone --example contract_api -- manifest-v2 > manifest.json
keldstone-client-gen manifest.json client.ts
```

```ts
import { createClient, KeldstoneError } from "./client.js";

const api = createClient({ baseUrl: "https://api.example.com" });
const user = await api.getUser({ id: 1 });

try {
  await api.getUser({ id: 0 });
} catch (error) {
  if (error instanceof KeldstoneError) {
    console.error(error.status, error.problem?.title);
  }
}
```

The generated client imports its runtime from `keldstone-client`. The runtime
uses the platform `fetch` API and has no Node.js dependency. The repository's
`docs/client.md` documents the full client guide, manifest format, supported
schema subset, and server-side contract requirements. Manifest versions 1
through 5 are accepted; v2 adds generated header/cookie inputs and local
constraint checks, v4 adds streaming responses, and v5 adds typed WebSocket
clients and streaming NDJSON request bodies.
