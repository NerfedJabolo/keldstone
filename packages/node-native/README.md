# keldstone-node-native

Optional native-engine transport for [`keldstone-node`](../node). The pure
TypeScript package remains installable without it.

The package loads a platform-native `keldstone_node_native.node` binary from one
of these locations, in order:

1. an explicit `path` option;
2. `KELDSTONE_NODE_NATIVE_ADDON`;
3. a binary bundled next to this package;
4. an installed platform package named `keldstone-node-native-<platform>-<arch>`
   (with `-gnu`/`-musl` variants considered on Linux).

Build the addon for the current host before packing:

```sh
pnpm --filter keldstone-node-native build:addon
pnpm --filter keldstone-node-native pack
```

`prepack` runs the same release build and copies the binary into the package
root. Publish one package per supported platform/target during release.

```ts
import { loadNativeAddon } from "keldstone-node-native";

const addon = loadNativeAddon();
const info = addon.listen("127.0.0.1", 0, dispatch, {
  timeout: 30_000,
});
```

The transport is a preview; protocol, streaming, cancellation, and
dedicated-host performance gates remain pending.
