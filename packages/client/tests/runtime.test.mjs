import test from "node:test";
import assert from "node:assert/strict";
import { once } from "node:events";
import { createServer } from "node:http";

import { RustifyError, createTransport } from "../dist/index.js";

async function withServer(run) {
  const requests = [];
  const server = createServer(async (req, res) => {
    let body = "";
    for await (const chunk of req) {
      body += chunk;
    }
    requests.push({
      method: req.method,
      url: req.url,
      headers: req.headers,
      body,
    });

    const url = req.url ?? "/";
    if (url.startsWith("/problem")) {
      res.writeHead(400, { "content-type": "application/problem+json" });
      res.end(
        JSON.stringify({
          type: "about:blank",
          title: "Bad Request",
          status: 400,
          detail: "invalid input",
          errors: [
            {
              pointer: "#/query/page",
              code: "invalid",
              message: "expected u32",
            },
          ],
        }),
      );
      return;
    }
    if (url.startsWith("/raw-error")) {
      res.writeHead(503, { "content-type": "text/plain" });
      res.end("upstream unavailable");
      return;
    }
    if (url.startsWith("/created")) {
      res.writeHead(201, { "content-type": "application/json" });
      res.end(JSON.stringify({ id: 1 }));
      return;
    }
    if (url.startsWith("/no-content")) {
      res.writeHead(204);
      res.end();
      return;
    }
    if (url.startsWith("/bad-json")) {
      res.writeHead(200, { "content-type": "text/plain" });
      res.end("not json");
      return;
    }
    if (url.startsWith("/empty")) {
      res.writeHead(200, { "content-type": "application/json" });
      res.end();
      return;
    }

    res.writeHead(200, { "content-type": "application/json" });
    res.end(
      JSON.stringify({
        method: req.method,
        url: req.url,
        headers: req.headers,
        body,
      }),
    );
  });

  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const address = server.address();
  assert.equal(typeof address, "object");
  assert.notEqual(address, null);
  const baseUrl = `http://127.0.0.1:${address.port}`;

  try {
    await run({ baseUrl, requests });
  } finally {
    server.closeAllConnections();
    await new Promise((resolve) => server.close(resolve));
  }
}

async function rejection(promise) {
  let caught;
  try {
    await promise;
  } catch (error) {
    caught = error;
  }
  assert.ok(caught instanceof RustifyError, "expected a RustifyError");
  return caught;
}

test("transport encodes query arrays, headers, and JSON bodies", async () => {
  await withServer(async ({ baseUrl, requests }) => {
    const transport = createTransport({
      baseUrl: `${baseUrl}/`,
      headers: async () => ({ "x-default": "default" }),
    });

    const result = await transport.request(
      {
        method: "POST",
        path: "/echo",
        query: {
          tags: ["a", "b"],
          page: 2,
          verbose: true,
          unused: undefined,
        },
        body: { name: "Ada" },
        expectedStatus: 200,
        expectBody: true,
      },
      {
        headers: {
          "x-request": "request",
          "x-default": "override",
        },
      },
    );

    const request = requests[0];
    assert.equal(request.method, "POST");
    assert.equal(
      request.url,
      "/echo?tags=a&tags=b&page=2&verbose=true",
    );
    assert.equal(request.headers["x-default"], "override");
    assert.equal(request.headers["x-request"], "request");
    assert.equal(request.headers["content-type"], "application/json");
    assert.equal(request.headers.accept, "application/json");
    assert.equal(request.body, JSON.stringify({ name: "Ada" }));
    assert.equal(result.url, request.url);
    assert.equal(result.body, request.body);
  });
});

test("transport encodes URL-encoded and multipart form bodies", async () => {
  await withServer(async ({ baseUrl, requests }) => {
    const transport = createTransport({ baseUrl });

    await transport.request({
      method: "POST",
      path: "/echo",
      body: { name: "Ada", tags: ["one", "two"] },
      bodyFormat: "urlencoded",
      expectedStatus: 200,
      expectBody: true,
    });
    assert.equal(
      requests[0].headers["content-type"],
      "application/x-www-form-urlencoded",
    );
    assert.equal(requests[0].body, "name=Ada&tags=one&tags=two");

    await transport.request({
      method: "POST",
      path: "/echo",
      body: { name: "Ada", tags: ["one", "two"] },
      bodyFormat: "multipart",
      expectedStatus: 200,
      expectBody: true,
    });
    assert.match(
      requests[1].headers["content-type"],
      /^multipart\/form-data; boundary=/,
    );
    assert.match(requests[1].body, /name="name"/);
    assert.match(requests[1].body, /Ada/);
    assert.match(requests[1].body, /name="tags"/);
  });
});

test("transport appends multipart Blob values", async () => {
  await withServer(async ({ baseUrl, requests }) => {
    const transport = createTransport({ baseUrl });
    await transport.request({
      method: "POST",
      path: "/echo",
      body: {
        name: "Ada",
        avatar: new File(["avatar"], "avatar.txt", { type: "text/plain" }),
      },
      bodyFormat: "multipart",
      expectedStatus: 200,
      expectBody: true,
    });
    assert.match(
      requests[0].headers["content-type"],
      /^multipart\/form-data; boundary=/,
    );
    assert.match(requests[0].body, /name="name"/);
    assert.match(requests[0].body, /name="avatar"; filename="avatar.txt"/);
    assert.match(requests[0].body, /Content-Type: text\/plain/);
    assert.match(requests[0].body, /avatar/);
  });
});

test("transport omits empty query arrays and encodes path values", async () => {
  await withServer(async ({ baseUrl, requests }) => {
    const transport = createTransport({ baseUrl });
    await transport.request({
      method: "GET",
      path: "/echo",
      query: { empty: [] },
      expectedStatus: 200,
      expectBody: true,
    });

    assert.equal(requests[0].url, "/echo");
    assert.equal(transport.encodePathValue("a/b c"), "a%2Fb%20c");
    assert.equal(transport.encodePathValue(true), "true");
    assert.throws(() => transport.encodePathValue(undefined), TypeError);
    assert.throws(() => transport.encodePathValue(null), TypeError);
  });
});

test("non-success responses become typed RustifyError instances", async () => {
  await withServer(async ({ baseUrl }) => {
    const transport = createTransport({ baseUrl });

    const problem = await rejection(
      transport.request({
        method: "GET",
        path: "/problem",
        expectedStatus: 200,
        expectBody: true,
      }),
    );
    assert.equal(problem.status, 400);
    assert.equal(problem.message, "Bad Request: invalid input");
    assert.equal(problem.problem.type, "about:blank");
    assert.equal(problem.problem.title, "Bad Request");
    assert.equal(problem.problem.errors[0].pointer, "#/query/page");
    assert.equal(problem.body.detail, "invalid input");

    const raw = await rejection(
      transport.request({
        method: "GET",
        path: "/raw-error",
        expectedStatus: 200,
        expectBody: true,
      }),
    );
    assert.equal(raw.status, 503);
    assert.equal(raw.problem, undefined);
    assert.equal(raw.body, "upstream unavailable");
    assert.equal(raw.message, "upstream unavailable");
  });
});

test("success statuses, bodyless responses, and contract violations are checked", async () => {
  await withServer(async ({ baseUrl }) => {
    const transport = createTransport({ baseUrl });

    const created = await transport.request({
      method: "GET",
      path: "/created",
      expectedStatus: 201,
      expectBody: true,
    });
    assert.deepEqual(created, { id: 1 });

    const mismatch = await rejection(
      transport.request({
        method: "GET",
        path: "/created",
        expectedStatus: 200,
        expectBody: true,
      }),
    );
    assert.equal(mismatch.status, 201);
    assert.equal(mismatch.problem, undefined);
    assert.deepEqual(mismatch.body, { id: 1 });

    const none = await transport.request({
      method: "GET",
      path: "/no-content",
      expectedStatus: 204,
      expectBody: false,
    });
    assert.equal(none, undefined);

    const badJson = await rejection(
      transport.request({
        method: "GET",
        path: "/bad-json",
        expectedStatus: 200,
        expectBody: true,
      }),
    );
    assert.equal(badJson.status, 200);
    assert.equal(badJson.body, "not json");
    assert.match(badJson.message, /parse/);

    const empty = await rejection(
      transport.request({
        method: "GET",
        path: "/empty",
        expectedStatus: 200,
        expectBody: true,
      }),
    );
    assert.equal(empty.status, 200);
    assert.equal(empty.body, "");
    assert.match(empty.message, /empty/);
  });
});

test("custom fetch, base URL normalization, and abort signals are supported", async () => {
  const controller = new AbortController();
  let seen;
  const transport = createTransport({
    baseUrl: "https://example.test/api/",
    fetch: async (input, init) => {
      seen = { input: String(input), init };
      return new Response(JSON.stringify({ ok: true }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    },
  });

  const result = await transport.request(
    {
      method: "GET",
      path: "/people",
      query: { q: "hello world" },
      expectedStatus: 200,
      expectBody: true,
    },
    { signal: controller.signal },
  );

  assert.deepEqual(result, { ok: true });
  assert.equal(seen.input, "https://example.test/api/people?q=hello+world");
  assert.equal(seen.init.method, "GET");
  assert.equal(seen.init.signal, controller.signal);
  assert.equal(seen.init.headers.get("accept"), "application/json");
});
