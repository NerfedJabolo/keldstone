# rustify-node

Node.js adapter for Rustify. TypeScript-only applications get Rustify's route
patterns, Standard Schema validation, response helpers, and Problem Details
conventions on Node's built-in HTTP server. The shipped adapter is pure
TypeScript/JavaScript and does not load a native addon or the Rust engine.

```ts
import { createServer, json } from "rustify-node";

const server = createServer();
server.get("/users/{id}", (ctx) => json({ id: ctx.params.id }));

const info = await server.listen({ port: 3000 });
console.log(`listening on ${info.address}`);
```

Routes use Rustify patterns (`{id}` and trailing `{*path}`), not Express
`:`-style parameters. The route table freezes once `listen()` starts. Request
bodies are buffered (16 MiB limit); handlers receive a typed context with lazy
`headers` and `signal` properties. Handlers may be synchronous or asynchronous.

The original M5 design used an N-API bridge. It missed the Fastify performance
gate after the bridge spike and bounded redesign; the shipped adapter uses the
Node-native fallback accepted in ADR 0010. See
[`docs/node-adapter.md`](../../docs/node-adapter.md) for the complete API,
timeouts, cancellation, error handling, gate results, and limitations.

Build and test from the repository root:

```sh
pnpm install
pnpm --filter rustify-node test
```

Node.js 20 or later is required. CI tests Node 22 and 24. The package has no
prebuilt platform binaries or native platform packages.
