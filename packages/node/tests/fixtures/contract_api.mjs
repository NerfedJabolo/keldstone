import { z } from "zod";

import { createServer, empty, HttpError, json } from "../../dist/index.js";

const idParams = z.object({
  id: z.coerce.number().int().min(0).max(4_294_967_295),
});
const userQuery = z.object({
  tags: z.preprocess(
    (value) => (value === undefined ? [] : Array.isArray(value) ? value : [value]),
    z.array(z.string()),
  ),
  verbose: z.enum(["true", "false"]).optional(),
});
const newUserBody = z.object({
  email: z.string().nullable().optional(),
  name: z.string(),
});

const userSchema = {
  kind: "object",
  fields: [
    {
      name: "email",
      optional: true,
      schema: { kind: "nullable", schema: { kind: "string" } },
    },
    { name: "id", schema: { kind: "integer", format: "uint32" } },
    {
      name: "metadata",
      schema: { kind: "map", values: { kind: "string" } },
    },
    { name: "name", schema: { kind: "string" } },
    {
      name: "roles",
      schema: {
        kind: "array",
        items: { kind: "enum", values: ["Admin", "Member"] },
      },
    },
    {
      name: "status",
      schema: {
        kind: "union",
        variants: [
          {
            kind: "object",
            fields: [
              {
                name: "kind",
                schema: { kind: "enum", values: ["active"] },
              },
              { name: "since", schema: { kind: "integer", format: "uint32" } },
            ],
          },
          {
            kind: "object",
            fields: [
              {
                name: "kind",
                schema: { kind: "enum", values: ["suspended"] },
              },
              {
                name: "reason",
                optional: true,
                schema: { kind: "nullable", schema: { kind: "string" } },
              },
            ],
          },
        ],
      },
    },
  ],
};

function buildApp() {
  const users = new Map([
    [
      1,
      {
        id: 1,
        name: "Ada",
        email: null,
        roles: ["Admin"],
        status: { kind: "active", since: 2020 },
        metadata: { source: "keldstone" },
      },
    ],
  ]);
  let nextId = 2;
  const server = createServer();

  server.get("/users/{id}", {
    params: idParams,
    query: userQuery,
    contract: {
      operationId: "getUser",
      input: {
        path: [{ name: "id", schema: { kind: "integer", format: "uint32" } }],
        query: [
          {
            name: "tags",
            optional: true,
            repeated: true,
            schema: { kind: "array", items: { kind: "string" } },
          },
          {
            name: "verbose",
            optional: true,
            schema: { kind: "boolean" },
          },
        ],
      },
      response: { status: 200, body: userSchema },
    },
    handler: (ctx) => {
      const user = users.get(Number(ctx.params.id));
      if (user === undefined) {
        throw new HttpError(404, "Not Found", "user does not exist");
      }
      return json(user);
    },
  });

  server.post("/users", {
    body: newUserBody,
    contract: {
      operationId: "createUser",
      input: {
        body: {
          name: "draft",
          schema: {
            kind: "object",
            fields: [
              {
                name: "email",
                optional: true,
                schema: { kind: "nullable", schema: { kind: "string" } },
              },
              { name: "name", schema: { kind: "string" } },
            ],
          },
        },
      },
      response: {
        status: 201,
        body: {
          kind: "object",
          fields: [
            { name: "id", schema: { kind: "integer", format: "uint32" } },
            { name: "name", schema: { kind: "string" } },
          ],
        },
      },
    },
    handler: (ctx) => {
      const id = nextId;
      nextId += 1;
      const draft = ctx.body;
      const user = {
        id,
        name: draft.name,
        email: draft.email ?? null,
        roles: ["Member"],
        status: { kind: "active", since: 2024 },
        metadata: {},
      };
      users.set(id, user);
      return json({ id, name: user.name }, { status: 201 });
    },
  });

  server.delete("/users/{id}", {
    params: idParams,
    contract: {
      operationId: "deleteUser",
      input: {
        path: [{ name: "id", schema: { kind: "integer", format: "uint32" } }],
      },
      response: { status: 204 },
    },
    handler: (ctx) => {
      users.delete(Number(ctx.params.id));
      return empty(204);
    },
  });

  server.get("/empty", {
    contract: {
      operationId: "getEmpty",
      response: { status: 204 },
    },
    handler: () => empty(204),
  });

  return server;
}

const mode = process.argv[2] ?? "serve";
if (mode === "manifest") {
  process.stdout.write(buildApp().contractManifestJson());
} else if (mode === "manifest-v2") {
  process.stdout.write(buildApp().contractManifestV2Json());
} else if (mode === "serve") {
  const address = process.argv[3] ?? "127.0.0.1:3000";
  const split = address.lastIndexOf(":");
  const host = address.slice(0, split);
  const port = Number(address.slice(split + 1));
  const server = buildApp();
  const info = await server.listen({ host, port });
  console.log(`listening on http://${info.address}`);
  const shutdown = () => {
    void server.close().finally(() => process.exit(0));
  };
  process.once("SIGTERM", shutdown);
  process.once("SIGINT", shutdown);
} else {
  console.error("usage: contract_api.mjs [manifest | manifest-v2 | serve <host:port>]");
  process.exit(2);
}
