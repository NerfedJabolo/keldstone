// Incremental SSE and NDJSON parsers for the panel response viewer.

/**
 * Decode a stream of byte chunks into text chunks.
 *
 * @param {AsyncIterable<Uint8Array>} chunks
 */
export async function* decodeTextChunks(chunks) {
  const decoder = new TextDecoder();
  for await (const chunk of chunks) {
    const text = decoder.decode(chunk, { stream: true });
    if (text.length > 0) yield text;
  }
  const tail = decoder.decode();
  if (tail.length > 0) yield tail;
}

/**
 * @param {AsyncIterable<string>} chunks
 */
export async function* parseSseText(chunks) {
  let buffer = "";
  let event;
  let id;
  let data = [];

  function* processLine(line) {
    const normalized = line.endsWith("\r") ? line.slice(0, -1) : line;
    if (normalized.length === 0) {
      if (data.length > 0) {
        const result = { data: data.join("\n") };
        if (event !== undefined) result.event = event;
        if (id !== undefined) result.id = id;
        event = undefined;
        id = undefined;
        data = [];
        yield result;
      }
      return;
    }
    if (normalized.startsWith(":")) return;
    const colon = normalized.indexOf(":");
    const field = colon === -1 ? normalized : normalized.slice(0, colon);
    let value = colon === -1 ? "" : normalized.slice(colon + 1);
    if (value.startsWith(" ")) value = value.slice(1);
    if (field === "event") event = value;
    else if (field === "id") id = value;
    else if (field === "data") data.push(value);
  }

  for await (const chunk of chunks) {
    buffer += chunk;
    let newline = buffer.indexOf("\n");
    while (newline !== -1) {
      const line = buffer.slice(0, newline);
      buffer = buffer.slice(newline + 1);
      yield* processLine(line);
      newline = buffer.indexOf("\n");
    }
  }
  if (buffer.length > 0) yield* processLine(buffer);
  if (data.length > 0) {
    const result = { data: data.join("\n") };
    if (event !== undefined) result.event = event;
    if (id !== undefined) result.id = id;
    yield result;
  }
}

/**
 * @param {AsyncIterable<string>} chunks
 */
export async function* parseNdjsonText(chunks) {
  let buffer = "";
  let lineNumber = 0;
  const parseLine = function* (line) {
    const normalized = line.endsWith("\r") ? line.slice(0, -1) : line;
    if (normalized.length === 0) return;
    try {
      yield JSON.parse(normalized);
    } catch (error) {
      throw new Error(
        `invalid NDJSON on line ${lineNumber}: ${error instanceof Error ? error.message : String(error)}`,
      );
    }
  };

  for await (const chunk of chunks) {
    buffer += chunk;
    let newline = buffer.indexOf("\n");
    while (newline !== -1) {
      const line = buffer.slice(0, newline);
      buffer = buffer.slice(newline + 1);
      lineNumber += 1;
      yield* parseLine(line);
      newline = buffer.indexOf("\n");
    }
  }
  if (buffer.length > 0) {
    lineNumber += 1;
    yield* parseLine(buffer);
  }
}

/** @param {string} text */
export function parseJsonMaybe(text) {
  try {
    return { ok: true, value: JSON.parse(text) };
  } catch {
    return { ok: false, value: text };
  }
}
