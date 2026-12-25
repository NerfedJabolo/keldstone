import test from "node:test";
import assert from "node:assert/strict";

import { z } from "zod";

import {
  createServer,
  HttpError,
  json,
  problem,
  raw,
  redirect,
} from "../dist/index.js";

async function withServer(server, run) {
  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  try {
    return await run(`http://127.0.0.1:${info.port}`, info);
  } finally {
    await server.close();
  }
}

test("routes, helpers, routing errors, and the frozen route table", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.get("/json", () => json({ message: "hello", items: [1, 2, 3] }));
  server.get("/string", () => "plain");
  server.post("/echo", (ctx) =>
    raw(ctx.body, { headers: { "content-type": "application/octet-stream" } }),
  );
  server.get("/empty", () => undefined);
  server.get("/custom", () =>
    json({ ok: true }, { status: 201, headers: { "x-custom": "yes" } }),
  );
  server.get("/headers", () =>
    json(
      { ok: true },
      {
        headers: {
          "x-repeat": ["a", "b"],
          "content-length": "999",
          connection: "close",
        },
      },
    ),
  );
  server.get("/redirect", () => redirect("/target", 301));
  server.get("/problem", () => problem(409, "Conflict", "already exists"));
  server.get("/users/{id}", (ctx) =>
    json({
      id: ctx.params.id,
      query: ctx.query,
      header: ctx.headers["x-test"],
    }),
  );
  server.get("/files/{*path}", (ctx) => json({ path: ctx.params.path }));
  server.get("/proto", (ctx) =>
    json({
      own: Object.hasOwn(ctx.query, "__proto__"),
      value: ctx.query["__proto__"],
      polluted: ({}).polluted ?? null,
    }),
  );

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/json`);
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-type"), "application/json");
    assert.deepEqual(await response.json(), {
      message: "hello",
      items: [1, 2, 3],
    });

    response = await fetch(`${base}/string`);
    assert.equal(response.status, 200);
    assert.equal(
      response.headers.get("content-type"),
      "text/plain; charset=utf-8",
    );
    assert.equal(await response.text(), "plain");

    response = await fetch(`${base}/echo`, {
      method: "POST",
      headers: { "content-type": "application/octet-stream" },
      body: Buffer.from("echo bytes"),
    });
    assert.equal(response.status, 200);
    assert.equal(
      response.headers.get("content-type"),
      "application/octet-stream",
    );
    assert.deepEqual(
      Buffer.from(await response.arrayBuffer()),
      Buffer.from("echo bytes"),
    );

    response = await fetch(`${base}/empty`);
    assert.equal(response.status, 204);
    assert.equal(await response.text(), "");

    response = await fetch(`${base}/custom`);
    assert.equal(response.status, 201);
    assert.equal(response.headers.get("x-custom"), "yes");
    assert.deepEqual(await response.json(), { ok: true });

    response = await fetch(`${base}/headers`);
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("x-repeat"), "a, b");
    assert.equal(response.headers.get("content-length"), "11");
    assert.deepEqual(await response.json(), { ok: true });

    response = await fetch(`${base}/redirect`, { redirect: "manual" });
    assert.equal(response.status, 301);
    assert.equal(response.headers.get("location"), "/target");
    assert.equal(await response.text(), "");

    response = await fetch(`${base}/problem`);
    assert.equal(response.status, 409);
    assert.equal(
      response.headers.get("content-type"),
      "application/problem+json",
    );
    assert.deepEqual(await response.json(), {
      type: "about:blank",
      title: "Conflict",
      status: 409,
      detail: "already exists",
    });

    response = await fetch(`${base}/users/abc?x=1&x=2&y=a+b`, {
      headers: { "x-test": "yes" },
    });
    assert.deepEqual(await response.json(), {
      id: "abc",
      query: { x: ["1", "2"], y: "a b" },
      header: "yes",
    });

    response = await fetch(`${base}/files/a/b/c`);
    assert.deepEqual(await response.json(), { path: "a/b/c" });

    response = await fetch(`${base}/proto?__proto__=polluted`);
    assert.deepEqual(await response.json(), {
      own: true,
      value: "polluted",
      polluted: null,
    });

    response = await fetch(`${base}/json`, { method: "POST" });
    assert.equal(response.status, 405);
    assert.equal(
      response.headers.get("content-type"),
      "application/problem+json",
    );
    assert.match(response.headers.get("allow") ?? "", /GET/);
    assert.equal((await response.json()).title, "Method Not Allowed");

    response = await fetch(`${base}/missing`);
    assert.equal(response.status, 404);
    assert.equal((await response.json()).title, "Not Found");

    response = await fetch(`${base}/json`, { method: "OPTIONS" });
    assert.equal(response.status, 204);
    assert.match(response.headers.get("allow") ?? "", /HEAD/);
    assert.equal(await response.text(), "");

    response = await fetch(`${base}/json`, { method: "HEAD" });
    assert.equal(response.status, 200);
    assert.equal(response.headers.get("content-type"), "application/json");
    assert.equal(await response.text(), "");

    assert.throws(
      () => server.get("/late", () => "no"),
      /route table is frozen/,
    );
    await assert.rejects(server.listen({ port: 0 }), /already been started/);
  });
});

test("route registration rejects invalid targets and validators", { timeout: 5_000 }, () => {
  const server = createServer();
  assert.throws(
    () => server.get("/missing-handler", {}),
    /needs a handler function/,
  );
  assert.throws(
    () =>
      server.get("/bad-params", {
        params: {},
        handler: () => "no",
      }),
    /Standard Schema/,
  );
  assert.throws(
    () =>
      server.post("/bad-body", {
        body: null,
        handler: () => "no",
      }),
    /Standard Schema/,
  );
  assert.throws(
    () => server.route("bad method", "/x", () => "no"),
    /invalid HTTP method/,
  );
});

test("route table validation rejects invalid patterns and conflicts", { timeout: 10_000 }, async () => {
  const invalid = createServer();
  invalid.get("/bad/{name", () => "no");
  await assert.rejects(invalid.listen({ port: 0 }), /invalid route pattern/);

  const duplicate = createServer();
  duplicate.get("/same", () => "one");
  duplicate.get("/same", () => "two");
  await assert.rejects(duplicate.listen({ port: 0 }), /route conflict/);
});

test("route matching keeps Rustify priority, backtracking, and method rules", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.get("/tree/static/leaf", () => json({ branch: "static" }));
  server.get("/tree/{name}/other", (ctx) =>
    json({ branch: "param", name: ctx.params.name }),
  );
  server.post("/fallback/static/leaf", () => json({ branch: "post" }));
  server.get("/fallback/{name}/leaf", (ctx) =>
    json({ branch: "param", name: ctx.params.name }),
  );

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/tree/static/leaf`);
    assert.deepEqual(await response.json(), { branch: "static" });

    // The static branch cannot complete this path, so matching backtracks to
    // the parameter branch.
    response = await fetch(`${base}/tree/static/other`);
    assert.deepEqual(await response.json(), {
      branch: "param",
      name: "static",
    });

    // A completed static path with a missing method does not fall back to a
    // parameter path that would accept the method.
    response = await fetch(`${base}/fallback/static/leaf`);
    assert.equal(response.status, 405);
    assert.match(await response.text(), /Method Not Allowed/);
  });
});

test("Standard Schema validators filter params, query, and body", { timeout: 15_000 }, async () => {
  const server = createServer();
  server.get("/users/{id}", {
    params: z.object({ id: z.coerce.number().int() }),
    query: z.object({
      tags: z.array(z.string()).optional(),
      limit: z.coerce.number().int().min(1).optional(),
    }),
    handler: (ctx) =>
      json({
        id: ctx.params.id,
        tags: ctx.query.tags ?? [],
        limit: ctx.query.limit ?? null,
      }),
  });
  server.post("/users", {
    body: z.object({ name: z.string().min(2) }),
    handler: (ctx) => json({ name: ctx.body.name }, { status: 201 }),
  });
  const asyncSchema = {
    "~standard": {
      version: 1,
      vendor: "test",
      validate: async (value) =>
        value?.value === "ok"
          ? { value: { value: "validated" } }
          : { issues: [{ message: "must be ok", path: ["value"] }] },
    },
  };
  server.get("/async/{value}", {
    params: asyncSchema,
    handler: (ctx) => json({ value: ctx.params.value }),
  });

  await withServer(server, async (base) => {
    let response = await fetch(
      `${base}/users/42?tags=a&tags=b&limit=2`,
    );
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), {
      id: 42,
      tags: ["a", "b"],
      limit: 2,
    });

    response = await fetch(`${base}/users/not-a-number?limit=0`);
    assert.equal(response.status, 400);
    assert.equal(
      response.headers.get("content-type"),
      "application/problem+json",
    );
    const invalid = await response.json();
    assert.equal(invalid.title, "Bad Request");
    const pointers = invalid.errors.map((issue) => issue.pointer);
    assert.ok(pointers.includes("#/params/id"));
    assert.ok(pointers.includes("#/query/limit"));
    assert.ok(invalid.errors.every((issue) => issue.code === "invalid"));

    response = await fetch(`${base}/users`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: '{"name":"a"}',
    });
    assert.equal(response.status, 400);
    assert.equal((await response.json()).errors[0].pointer, "#/body/name");

    response = await fetch(`${base}/users`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: '{"name":"Grace"}',
    });
    assert.equal(response.status, 201);
    assert.deepEqual(await response.json(), { name: "Grace" });

    response = await fetch(`${base}/users`, {
      method: "POST",
      headers: { "content-type": "application/json" },
      body: "{bad json",
    });
    assert.equal(response.status, 400);
    const malformed = await response.json();
    assert.equal(malformed.errors[0].pointer, "#/body");
    assert.equal(malformed.errors[0].code, "invalid_json");

    response = await fetch(`${base}/async/ok`);
    assert.equal(response.status, 200);
    assert.deepEqual(await response.json(), { value: "validated" });

    response = await fetch(`${base}/async/no`);
    assert.equal(response.status, 400);
    assert.equal((await response.json()).errors[0].pointer, "#/params/value");
  });
});

test("handler errors are sanitized and timeouts abort the handler signal", { timeout: 15_000 }, async () => {
  const reported = [];
  let aborted = false;
  const server = createServer({
    requestTimeoutMs: 150,
    onError: (error) => reported.push(error),
  });
  server.get("/boom", async () => {
    throw new Error("secret detail");
  });
  server.get("/http-error", () => {
    throw new HttpError(418, "I'm a Teapot", "short and stout");
  });
  server.get("/slow", (ctx) => {
    return new Promise((resolve) => {
      ctx.signal.addEventListener("abort", () => {
        aborted = true;
        resolve(undefined);
      });
    });
  });

  await withServer(server, async (base) => {
    let response = await fetch(`${base}/boom`);
    assert.equal(response.status, 500);
    assert.equal(reported.length, 1);
    assert.equal(reported[0].message, "secret detail");
    const failure = await response.json();
    assert.equal(failure.title, "Internal Server Error");
    assert.equal("detail" in failure, false);

    response = await fetch(`${base}/http-error`);
    assert.equal(response.status, 418);
    assert.equal(reported.length, 1);
    assert.deepEqual(await response.json(), {
      type: "about:blank",
      title: "I'm a Teapot",
      status: 418,
      detail: "short and stout",
    });

    response = await fetch(`${base}/slow`);
    assert.equal(response.status, 504);
    for (let attempt = 0; attempt < 50 && !aborted; attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    assert.equal(aborted, true);
  });
});

test("the bounded in-flight limit sheds load with 503", { timeout: 15_000 }, async () => {
  const server = createServer({ maxInFlight: 1 });
  let signalStarted;
  const started = new Promise((resolve) => {
    signalStarted = resolve;
  });
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  server.get("/gate", async () => {
    signalStarted();
    await gate;
    return json({ ok: true });
  });

  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  const base = `http://127.0.0.1:${info.port}`;
  try {
    const first = fetch(`${base}/gate`);
    await started;
    const second = await fetch(`${base}/gate`);
    assert.equal(second.status, 503);
    assert.equal(
      second.headers.get("content-type"),
      "application/problem+json",
    );
    assert.equal((await second.json()).title, "Service Unavailable");

    release();
    const firstResponse = await first;
    assert.equal(firstResponse.status, 200);
    assert.deepEqual(await firstResponse.json(), { ok: true });
  } finally {
    release();
    await server.close();
  }
});

test("a client disconnect aborts the handler signal", { timeout: 15_000 }, async () => {
  let aborted = false;
  let startedHandler;
  const started = new Promise((resolve) => {
    startedHandler = resolve;
  });
  const server = createServer({ requestTimeoutMs: 10_000 });
  server.get("/disconnect", (ctx) =>
    new Promise((resolve) => {
      startedHandler();
      ctx.signal.addEventListener(
        "abort",
        () => {
          aborted = true;
          resolve(undefined);
        },
        { once: true },
      );
    }),
  );

  const info = await server.listen({ host: "127.0.0.1", port: 0 });
  const base = `http://127.0.0.1:${info.port}`;
  const controller = new AbortController();
  const request = fetch(`${base}/disconnect`, {
    signal: controller.signal,
  }).catch(() => undefined);
  try {
    await started;
    controller.abort();
    await request;
    for (let attempt = 0; attempt < 100 && !aborted; attempt += 1) {
      await new Promise((resolve) => setTimeout(resolve, 10));
    }
    assert.equal(aborted, true);
  } finally {
    await server.close();
  }
});
