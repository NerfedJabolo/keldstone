// Copyable curl and fetch snippets for the request tester.

/** @param {string} value */
export function shellQuote(value) {
  return `'${String(value).replaceAll("'", "'\\''")}'`;
}

/**
 * @param {{
 *   method: string,
 *   url: string,
 *   headers?: Array<[string, string]>,
 *   snippet?: { bodyFormat?: string | null, bodyText?: string | null, formFields?: Array<[string, string]>, fileFields?: string[] }
 * }} request
 */
export function curlSnippet(request) {
  const lines = [
    `curl -X ${shellQuote(request.method)} ${shellQuote(request.url)}`,
  ];
  for (const [name, value] of request.headers ?? []) {
    lines.push(`  -H ${shellQuote(`${name}: ${value}`)}`);
  }
  const snippet = request.snippet ?? {};
  if (snippet.bodyFormat === "multipart") {
    for (const [name, value] of snippet.formFields ?? []) {
      lines.push(`  -F ${shellQuote(`${name}=${value}`)}`);
    }
    for (const name of snippet.fileFields ?? []) {
      lines.push(`  -F ${shellQuote(`${name}=@/path/to/file`)}`);
    }
  } else if (snippet.bodyText !== null && snippet.bodyText !== undefined) {
    lines.push(`  --data-raw ${shellQuote(snippet.bodyText)}`);
  }
  return lines.join(" \\\n");
}

/**
 * @param {{
 *   method: string,
 *   url: string,
 *   headers?: Array<[string, string]>,
 *   snippet?: { bodyFormat?: string | null, bodyText?: string | null }
 * }} request
 */
export function fetchSnippet(request) {
  const headers = Object.fromEntries(request.headers ?? []);
  const snippet = request.snippet ?? {};
  const bodyFormat = snippet.bodyFormat ?? null;
  const hasBodyText = snippet.bodyText !== null && snippet.bodyText !== undefined;
  const hasBody = bodyFormat === "multipart" || bodyFormat === "ndjson" || hasBodyText;
  const lines = [`const response = await fetch(${JSON.stringify(request.url)}, {`];
  lines.push(`  method: ${JSON.stringify(request.method)},`);
  if (Object.keys(headers).length > 0) {
    lines.push(`  headers: ${JSON.stringify(headers)},`);
  }
  if (bodyFormat === "ndjson" && hasBodyText) {
    lines.push(
      `  body: new ReadableStream({ start(controller) { controller.enqueue(new TextEncoder().encode(${JSON.stringify(snippet.bodyText)})); controller.close(); } }),`,
    );
    lines.push(`  duplex: "half",`);
  } else if (bodyFormat === "multipart") {
    lines.push(`  body: (() => {`);
    lines.push(`    const form = new FormData();`);
    for (const [name, value] of snippet.formFields ?? []) {
      lines.push(`    form.append(${JSON.stringify(name)}, ${JSON.stringify(value)});`);
    }
    for (const name of snippet.fileFields ?? []) {
      lines.push(
        `    form.append(${JSON.stringify(name)}, /* File for ${name} */ new Blob([]), ${JSON.stringify(name)});`,
      );
    }
    lines.push(`    return form;`);
    lines.push(`  })(),`);
  } else if (hasBody && hasBodyText) {
    lines.push(`  body: ${JSON.stringify(snippet.bodyText)},`);
  }
  lines.push(`  credentials: "same-origin",`);
  lines.push(`});`);
  lines.push(`const body = await response.text();`);
  return lines.join("\n");
}
