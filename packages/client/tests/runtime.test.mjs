import test from "node:test";
import assert from "node:assert/strict";
import { once } from "node:events";
import { createServer } from "node:http";

import { KeldstoneError, createTransport } from "../dist/index.js";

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
  assert.ok(caught instanceof KeldstoneError, "expected a KeldstoneError");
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

test("non-success responses become typed KeldstoneError instances", async () => {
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

test("transport parses SSE events and NDJSON streams", async () => {
  const encoder = new TextEncoder();
  const responses = [
    new Response(
      new ReadableStream({
        start(controller) {
          controller.enqueue(encoder.encode('event: tick\nid: 1\ndata: {"n":1}\n\n'));
          controller.enqueue(encoder.encode('event: tick\nid: 2\ndata: {"n":2}\n\n'));
          controller.close();
        },
      }),
      { status: 200 },
    ),
    new Response(
      new ReadableStream({
        start(controller) {
          controller.enqueue(encoder.encode('{"id":"a"}\n{"id":"b"}\n'));
          controller.close();
        },
      }),
      { status: 200 },
    ),
  ];
  const transport = createTransport({
    baseUrl: "http://example.test",
    fetch: async () => responses.shift(),
  });
  const sse = [];
  for await (const event of transport.sse({
    method: "GET",
    path: "/events",
    expectedStatus: 200,
    expectBody: true,
  })) {
    sse.push(event);
  }
  assert.deepEqual(sse, [
    { event: "tick", id: "1", data: { n: 1 } },
    { event: "tick", id: "2", data: { n: 2 } },
  ]);
  const ndjson = [];
  for await (const item of transport.ndjson({
    method: "GET",
    path: "/items",
    expectedStatus: 200,
    expectBody: true,
  })) {
    ndjson.push(item);
  }
  assert.deepEqual(ndjson, [{ id: "a" }, { id: "b" }]);
});

test("transport streams raw byte chunks", async () => {
  const encoder = new TextEncoder();
  const transport = createTransport({
    baseUrl: "http://example.test",
    fetch: async () =>
      new Response(
        new ReadableStream({
          start(controller) {
            controller.enqueue(encoder.encode("abc"));
            controller.enqueue(encoder.encode("def"));
            controller.close();
          },
        }),
        { status: 200 },
      ),
  });
  const chunks = [];
  for await (const chunk of transport.bytes({
    method: "GET",
    path: "/raw",
    expectedStatus: 200,
    expectBody: true,
  })) {
    chunks.push(chunk);
  }
  assert.deepEqual(
    chunks.map((chunk) => new TextDecoder().decode(chunk)).join(""),
    "abcdef",
  );
});

test("transport opens and iterates typed WebSocket JSON messages", async () => {
  class FakeSocket {
    constructor(url, protocols, options) {
      this.url = url;
      this.protocols = protocols;
      this.options = options;
      this.sent = [];
      this.listeners = new Map();
      this.closed = false;
      queueMicrotask(() => this.emit("open", {}));
    }
    addEventListener(type, listener) {
      const list = this.listeners.get(type) ?? [];
      list.push(listener);
      this.listeners.set(type, list);
    }
    emit(type, event) {
      for (const listener of this.listeners.get(type) ?? []) listener(event);
    }
    send(data) {
      this.sent.push(data);
    }
    close(code = 1000, reason = "") {
      this.closed = true;
      this.emit("close", { code, reason, wasClean: true });
    }
  }
  let socket;
  const transport = createTransport({
    baseUrl: "http://example.test/api",
    fetch: async () => new Response("{}", { status: 200 }),
    webSocket: (url, protocols, options) => {
      socket = new FakeSocket(url, protocols, options);
      return socket;
    },
  });
  const connection = await transport.webSocket(
    {
      path: "/chat/room",
      query: { name: "alice" },
      protocols: ["chat"],
    },
    {},
  );
  await connection.ready;
  assert.equal(socket.url, "ws://example.test/api/chat/room?name=alice");
  assert.deepEqual(socket.protocols, ["chat"]);
  connection.send({ text: "hello" });
  assert.deepEqual(socket.sent, ['{"text":"hello"}']);
  socket.emit("message", { data: '{"text":"echo"}' });
  const iterator = connection[Symbol.asyncIterator]();
  const first = await iterator.next();
  assert.deepEqual(first, { value: { text: "echo" }, done: false });
  connection.close(1000, "bye");
  const second = await iterator.next();
  assert.equal(second.done, true);
  const info = await connection.closed;
  assert.deepEqual(info, { code: 1000, reason: "bye", wasClean: true });
});

test("transport streams NDJSON request bodies", async () => {
  let seen;
  const transport = createTransport({
    baseUrl: "http://example.test",
    fetch: async (_url, init) => {
      const text = await new Response(init.body).text();
      seen = {
        text,
        contentType: init.headers.get("content-type"),
        duplex: init.duplex,
      };
      return new Response("{}", { status: 200 });
    },
  });
  async function* events() {
    yield { n: 1 };
    yield { n: 2 };
  }
  const result = await transport.request({
    method: "POST",
    path: "/ingest",
    body: events(),
    bodyFormat: "ndjson",
    expectedStatus: 200,
    expectBody: true,
  });
  assert.deepEqual(result, {});
  assert.equal(seen.text, '{"n":1}\n{"n":2}\n');
  assert.equal(seen.contentType, "application/x-ndjson");
  assert.equal(seen.duplex, "half");
});
