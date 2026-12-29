import test from "node:test";
import assert from "node:assert/strict";

import {
  availableKinds,
  availableMethods,
  availableTags,
  filterRoutes,
} from "../../assets/modules/catalog.js";
import {
  buildRawRequest,
  buildRequestUrl,
  buildTypedRequest,
  headerEntries,
  missingRequiredFields,
  normalizeNdjsonText,
  parseHeaderLines,
  queryEntries,
  renderPath,
  serializeUrlEncoded,
} from "../../assets/modules/request.js";
import {
  constraintsLabel,
  schemaExample,
  schemaLabel,
} from "../../assets/modules/schema.js";
import { curlSnippet, fetchSnippet, shellQuote } from "../../assets/modules/snippets.js";
import {
  parseNdjsonText,
  parseSseText,
} from "../../assets/modules/streaming.js";
import { createHistory, historyLabel } from "../../assets/modules/history.js";
import { clearSaved, loadSaved, removeSaved, saveRequest } from "../../assets/modules/saved.js";
import {
  applyEnvironmentHeaders,
  clearEnvironments,
  loadEnvironments,
  removeEnvironment,
  saveEnvironment,
} from "../../assets/modules/environments.js";

test("catalog filters routes by query, method, kind, and tag", () => {
  const routes = [
    {
      method: "GET",
      path: "/users/{id}",
      kind: "typed",
      name: "get_user",
      tags: ["users"],
      summary: "Read a user",
    },
    {
      method: "POST",
      path: "/events",
      kind: "raw",
      requestStreaming: true,
      tags: ["events"],
    },
  ];
  assert.deepEqual(availableMethods(routes), ["GET", "POST"]);
  assert.deepEqual(availableKinds(routes), ["typed", "raw"]);
  assert.deepEqual(availableTags(routes), ["events", "users"]);
  assert.equal(filterRoutes(routes, { query: "read" }).length, 1);
  assert.equal(filterRoutes(routes, { query: "users", method: "POST" }).length, 0);
  assert.equal(filterRoutes(routes, { kind: "raw" })[0].path, "/events");
  assert.equal(filterRoutes(routes, { tag: "users" })[0].name, "get_user");
});

test("schema helpers produce labels, examples, and constraints", () => {
  const schema = {
    kind: "object",
    fields: [
      { name: "id", optional: false, schema: { kind: "integer", format: "u32" } },
      { name: "tags", optional: true, schema: { kind: "array", items: { kind: "string" } } },
    ],
  };
  assert.equal(schemaLabel(schema), "object");
  assert.deepEqual(schemaExample(schema), { id: 0, tags: [] });
  assert.equal(schemaLabel({ kind: "nullable", schema: { kind: "string" } }), "string | null");
  assert.equal(
    constraintsLabel([
      { kind: "minimum", value: 1 },
      { kind: "max_length", value: 8 },
    ]),
    "min 1; max length 8",
  );
});

test("path rendering encodes values and validates catch-all input", () => {
  assert.equal(renderPath("/users/{id}", { id: "a b/c" }), "/users/a%20b%2Fc");
  assert.equal(renderPath("/files/{*path}", { path: "a b/c" }), "/files/a%20b/c");
  assert.equal(renderPath("/files/{*path}", { path: "" }), "/files/");
  assert.throws(() => renderPath("/users/{id}", {}), /missing path parameter/);
  assert.throws(() => renderPath("/files/{*path}", { path: "/a" }), /relative path/);
  assert.throws(() => renderPath("/files/{*path}", { path: "a//b" }), /empty segments/);
});

test("query, header, and URL helpers enforce browser constraints", () => {
  const fields = [
    { name: "tags", optional: false, repeated: true },
    { name: "page", optional: true, repeated: false },
  ];
  assert.deepEqual(
    queryEntries(fields, { tags: ["a", "b"], page: "2" }),
    [["tags", "a"], ["tags", "b"], ["page", "2"]],
  );
  assert.throws(
    () => headerEntries([{ name: "Cookie" }], { Cookie: "session=x" }),
    /cannot set/,
  );
  assert.deepEqual(parseHeaderLines("X-Test: one\nX-Test: two"), [
    ["X-Test", "one"],
    ["X-Test", "two"],
  ]);
  const url = buildRequestUrl("/users/1", [["tag", "a b"]], "http://example.test");
  assert.equal(url.toString(), "http://example.test/users/1?tag=a+b");
  assert.throws(
    () => buildRequestUrl("//evil.test/users", [], "http://example.test"),
    /same-origin/,
  );
  assert.throws(
    () => buildRawRequest({ method: "GET", path: "/x", bodyText: "{}" }),
    /cannot have a body/,
  );
});

test("typed request building supports JSON, form, multipart, and streams", () => {
  const base = {
    method: "POST",
    path: "/events/{id}",
    contract: {
      input: {
        path: [{ name: "id", optional: false, schema: { kind: "string" }, constraints: [] }],
        query: [{ name: "page", optional: true, schema: { kind: "integer", format: "u32" }, constraints: [] }],
        headers: [{ name: "X-Trace", optional: true, schema: { kind: "string" }, constraints: [] }],
        cookies: [{ name: "session", optional: true, schema: { kind: "string" }, constraints: [] }],
        body: {
          name: "body",
          format: "json",
          schema: { kind: "object", fields: [{ name: "value", optional: false, schema: { kind: "string" } }] },
        },
        files: [],
      },
    },
  };
  const json = buildTypedRequest(base, {
    pathValues: { id: "42" },
    values: { page: "2", "X-Trace": "trace" },
    bodyValue: { value: "hello" },
  });
  assert.equal(json.path, "/events/42");
  assert.deepEqual(json.query, [["page", "2"]]);
  assert.deepEqual(json.headers, [["X-Trace", "trace"]]);
  assert.equal(json.body, '{"value":"hello"}');
  assert.equal(json.contentType, "application/json");
  assert.equal(json.cookieFields.length, 1);

  const formRoute = {
    ...base,
    contract: {
      input: {
        ...base.contract.input,
        body: { name: "body", format: "urlencoded", schema: base.contract.input.body.schema },
      },
    },
  };
  const form = buildTypedRequest(formRoute, {
    pathValues: { id: "42" },
    bodyValue: { value: "a b", tags: ["x", "y"] },
  });
  assert.equal(form.body, "value=a+b&tags=x&tags=y");
  assert.equal(form.contentType, "application/x-www-form-urlencoded");

  const multipartRoute = {
    ...base,
    contract: {
      input: {
        ...base.contract.input,
        body: { name: "body", format: "multipart", schema: base.contract.input.body.schema },
        files: [{ name: "file", optional: false, repeated: false, schema: { kind: "file" }, constraints: [] }],
      },
    },
  };
  const multipart = buildTypedRequest(multipartRoute, {
    pathValues: { id: "42" },
    bodyValue: { value: "hello" },
    files: { file: new Blob(["data"], { type: "text/plain" }) },
  });
  assert.equal(multipart.bodyFormat, "multipart");
  assert.equal(multipart.contentType, null);
  assert.equal(multipart.body.get("value"), "hello");
  assert.ok(multipart.body.get("file") instanceof Blob);
  assert.deepEqual(multipart.snippet.fileFields, ["file"]);

  const streamRoute = {
    method: "POST",
    path: "/events",
    contract: {
      input: {
        path: [],
        query: [],
        headers: [],
        cookies: [],
        body: null,
        files: [],
      },
      requestStream: { name: "body", format: "ndjson", schema: { kind: "string" } },
    },
  };
  const stream = buildTypedRequest(streamRoute, { requestStreamText: '{"value":1}' });
  assert.equal(stream.bodyFormat, "ndjson");
  assert.equal(stream.contentType, "application/x-ndjson");
  assert.equal(stream.snippet.bodyText, '{"value":1}\n');
  assert.equal(stream.streamingBody, true);
  assert.equal(normalizeNdjsonText(""), "");
  assert.equal(normalizeNdjsonText("x"), "x\n");
});

test("required field checks and urlencoded serialization are explicit", () => {
  const route = {
    contract: {
      input: {
        path: [{ name: "id", optional: false, schema: { kind: "string" }, constraints: [] }],
        query: [{ name: "page", optional: false, schema: { kind: "integer", format: "u32" }, constraints: [] }],
        headers: [],
        cookies: [],
        files: [{ name: "file", optional: false, schema: { kind: "file" }, constraints: [] }],
      },
    },
  };
  assert.deepEqual(
    missingRequiredFields(route, { pathValues: {}, values: {}, files: {} }),
    ["id", "page", "file"],
  );
  assert.equal(serializeUrlEncoded({ a: "x y", list: [1, 2] }), "a=x+y&list=1&list=2");
  assert.equal(normalizeNdjsonText("a\n"), "a\n");
});

test("streaming parsers handle fragmented chunks, CRLF, blank lines, and errors", async () => {
  async function* chunks(values) {
    for (const value of values) yield value;
  }
  const sse = [];
  for await (const event of parseSseText(
    chunks(['event: update\ndata: {"n":', '1}\r\n', "\n", "data: tail\n\n"]),
  )) {
    sse.push(event);
  }
  assert.deepEqual(sse, [
    { event: "update", data: '{"n":1}' },
    { data: "tail" },
  ]);

  const items = [];
  for await (const item of parseNdjsonText(chunks(['{"n":', '1}\r\n\n', '{"n":2}']))) {
    items.push(item);
  }
  assert.deepEqual(items, [{ n: 1 }, { n: 2 }]);
  await assert.rejects(
    async () => {
      for await (const _ of parseNdjsonText(chunks(["bad\n"]))) {
        // consume
      }
    },
    /line 1/,
  );
});

test("snippets quote shell input and render curl/fetch examples", () => {
  assert.equal(shellQuote("a'b"), "'a'\\''b'");
  const request = {
    method: "POST",
    url: "http://example.test/users",
    headers: [["content-type", "application/json"]],
    snippet: { bodyFormat: "json", bodyText: '{"name":"Ada"}', formFields: [], fileFields: [] },
  };
  assert.match(curlSnippet(request), /curl -X 'POST' 'http:\/\/example\.test\/users'/);
  assert.match(curlSnippet(request), /--data-raw '\{"name":"Ada"\}'/);
  assert.match(fetchSnippet(request), /credentials: "same-origin"/);
  const multipart = {
    method: "POST",
    url: "http://example.test/upload",
    headers: [],
    snippet: { bodyFormat: "multipart", bodyText: null, formFields: [["name", "Ada"]], fileFields: ["file"] },
  };
  assert.match(curlSnippet(multipart), /-F 'name=Ada'/);
  assert.match(curlSnippet(multipart), /-F 'file=@\/path\/to\/file'/);
  assert.match(fetchSnippet(multipart), /new FormData\(\)/);
  assert.match(fetchSnippet(multipart), /form\.append\("name", "Ada"\)/);
  const streamed = {
    method: "POST",
    url: "http://example.test/events",
    headers: [["content-type", "application/x-ndjson"]],
    snippet: { bodyFormat: "ndjson", bodyText: '{"n":1}\n', formFields: [], fileFields: [] },
  };
  assert.match(fetchSnippet(streamed), /new ReadableStream/);
  assert.match(fetchSnippet(streamed), /duplex: "half"/);
});

test("request history is bounded and contains only summary data", () => {
  const history = createHistory(2);
  history.add({
    method: "get",
    path: "/users",
    status: 200,
    elapsedMs: 12.4,
    headers: { authorization: "secret" },
  });
  assert.deepEqual(Object.keys(history.items()[0]).sort(), [
    "at",
    "elapsedMs",
    "method",
    "path",
    "status",
  ]);
  assert.equal(history.items()[0].method, "GET");
  assert.equal(history.items()[0].elapsedMs, 12);
  assert.match(historyLabel(history.items()[0]), /GET \/users · 200 · 12 ms/);
  history.add({ method: "POST", path: "/a", status: 201 });
  history.add({ method: "DELETE", path: "/b", status: 204 });
  assert.equal(history.items().length, 2);
  assert.equal(history.items()[0].path, "/b");
});

test("saved requests are bounded, filterable by id, and tolerate storage failure", () => {
  const data = new Map();
  const storage = {
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => data.set(key, value),
    removeItem: (key) => data.delete(key),
  };
  assert.equal(saveRequest({ routeKey: "GET /users", method: "get", path: "/users", url: "http://localhost/users" }, storage), true);
  const saved = loadSaved(storage);
  assert.equal(saved.length, 1);
  assert.equal(saved[0].method, "GET");
  assert.equal(saved[0].body, undefined);
  removeSaved(saved[0].id, storage);
  assert.equal(loadSaved(storage).length, 0);
  saveRequest({ routeKey: "x" }, storage);
  clearSaved(storage);
  assert.deepEqual(loadSaved(storage), []);
  const failing = {
    getItem: () => {
      throw new Error("blocked");
    },
    setItem: () => {
      throw new Error("blocked");
    },
    removeItem: () => {
      throw new Error("blocked");
    },
  };
  assert.equal(saveRequest({ routeKey: "x" }, failing), false);
  assert.deepEqual(loadSaved(failing), []);
});

test("environments store header presets and request headers take precedence", () => {
  const data = new Map();
  const storage = {
    getItem: (key) => data.get(key) ?? null,
    setItem: (key, value) => data.set(key, value),
    removeItem: (key) => data.delete(key),
  };
  const environment = saveEnvironment(
    { name: "staging", headers: [["X-Tenant", "acme"], ["Authorization", "Bearer one"]] },
    storage,
  );
  assert.ok(environment);
  assert.equal(loadEnvironments(storage).length, 1);
  assert.deepEqual(
    applyEnvironmentHeaders([["authorization", "Bearer two"], ["Accept", "application/json"]], [
      ["X-Tenant", "acme"],
      ["Authorization", "Bearer one"],
    ]),
    [
      ["X-Tenant", "acme"],
      ["authorization", "Bearer two"],
      ["Accept", "application/json"],
    ],
  );
  removeEnvironment(environment.id, storage);
  assert.equal(loadEnvironments(storage).length, 0);
  saveEnvironment({ name: "one", headers: [] }, storage);
  clearEnvironments(storage);
  assert.deepEqual(loadEnvironments(storage), []);
  assert.equal(saveEnvironment({ name: "  ", headers: [] }, storage), null);
  assert.equal(saveEnvironment({ name: "x" }, null), null);
});
