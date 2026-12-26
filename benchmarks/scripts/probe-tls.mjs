// Readiness probe for HTTPS HTTP/1.1 and secure HTTP/2 benchmark servers.
// Usage: node probe-tls.mjs <https|h2> <url>

import http2 from "node:http2";
import https from "node:https";

const [mode, url] = process.argv.slice(2);
if ((mode !== "https" && mode !== "h2") || !url) {
  process.exit(2);
}

const timeout = setTimeout(() => process.exit(1), 2_000);
timeout.unref();

if (mode === "h2") {
  const client = http2.connect(url, { rejectUnauthorized: false });
  client.on("error", () => process.exit(1));
  const request = client.request({ ":method": "GET", ":path": "/static" });
  let status = 0;
  request.on("response", (headers) => {
    status = headers[":status"] ?? 0;
  });
  request.on("data", () => {});
  request.on("end", () => {
    client.close();
    process.exit(status === 200 ? 0 : 1);
  });
  request.on("error", () => process.exit(1));
  request.end();
} else {
  const target = new URL(url);
  if (target.pathname === "/") {
    target.pathname = "/static";
  }
  const request = https.get(
    target,
    { rejectUnauthorized: false },
    (response) => {
      response.resume();
      response.on("end", () => {
        process.exit(response.statusCode === 200 ? 0 : 1);
      });
    },
  );
  request.on("error", () => process.exit(1));
}
