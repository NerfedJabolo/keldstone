// Fastify HTTP/1.1 baseline for the Rustify Node adapter gate.
//
// This is intentionally a normal, small Fastify app: no custom server hooks,
// no native addons, no caching of responses. It answers the same bytes as the
// Rustify reference workloads so the future Node adapter is compared against a
// real, idiomatic TypeScript/JavaScript framework baseline.

import Fastify from "fastify";

const STATIC_BODY = Buffer.from("hello from rustify\n");
const JSON_BODY = Buffer.from('{"message":"hello","items":[1,2,3]}');
const ECHO_CONTENT_TYPE = "application/octet-stream";
const DEFAULT_ADDR = "127.0.0.1:3002";

function parseAddress(argv) {
  let raw = DEFAULT_ADDR;
  if (argv[2] === "--addr") {
    if (!argv[3]) {
      throw new Error("--addr requires host:port");
    }
    raw = argv[3];
  } else if (argv[2]) {
    raw = argv[2];
  }

  if (raw.startsWith("[")) {
    const closing = raw.indexOf("]");
    if (closing === -1 || raw[closing + 1] !== ":") {
      throw new Error(`invalid address: ${raw}`);
    }
    return { host: raw.slice(1, closing), port: Number(raw.slice(closing + 2)) };
  }

  const separator = raw.lastIndexOf(":");
  if (separator === -1) {
    throw new Error(`invalid address: ${raw}`);
  }
  return { host: raw.slice(0, separator), port: Number(raw.slice(separator + 1)) };
}

const app = Fastify({
  logger: false,
  bodyLimit: 16 * 1024 * 1024,
});

// Echo needs raw bytes regardless of the media type chosen by the load tool.
app.addContentTypeParser("*", { parseAs: "buffer" }, (_request, body, done) => {
  done(null, body);
});

app.get("/static", async (_request, reply) => {
  reply.header("content-type", "text/plain; charset=utf-8");
  return reply.send(STATIC_BODY);
});

app.get("/json", async (_request, reply) => {
  reply.header("content-type", "application/json");
  return reply.send(JSON_BODY);
});

app.get("/users/:id", async (request, reply) => {
  return reply.send({ id: request.params.id });
});

app.post("/echo", async (request, reply) => {
  reply.header("content-type", ECHO_CONTENT_TYPE);
  return reply.send(request.body ?? Buffer.alloc(0));
});

const { host, port } = parseAddress(process.argv);
const address = await app.listen({ host, port });
console.log(`fastify-baseline listening on ${address}`);
