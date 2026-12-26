# rustify-node-native

Optional native-engine transport for [`rustify-node`](../node). The pure
TypeScript package remains installable without it.

The package loads a platform-native `rustify_node_native.node` binary from one
of these locations, in order:

1. an explicit `path` option;
2. `RUSTIFY_NODE_NATIVE_ADDON`;
3. a binary bundled next to this package;
4. an installed platform package named `rustify-node-native-<platform>-<arch>`
   (with `-gnu`/`-musl` variants considered on Linux).

Build the addon for the current host before packing:

```sh
pnpm --filter rustify-node-native build:addon
pnpm --filter rustify-node-native pack
```

`prepack` runs the same release build and copies the binary into the package
root. Publish one package per supported platform/target during release.

```ts
import { loadNativeAddon } from "rustify-node-native";

const addon = loadNativeAddon();
const info = addon.listen("127.0.0.1", 0, dispatch, {
  timeout: 30_000,
});
```

The transport is a preview; protocol, streaming, cancellation, and
dedicated-host performance gates remain pending.
