import { Buffer } from "node:buffer";

/** The streamed request body exceeded the configured limit. */
export class RequestBodyTooLargeError extends Error {
  constructor() {
    super("request body exceeds the configured limit");
    this.name = "RequestBodyTooLargeError";
  }
}

/**
 * A lazy, byte-bounded reader over an incoming request stream.
 *
 * The source is not read until a handler asks for chunks. Reads enforce the
 * configured byte limit and propagate source aborts.
 */
export class RequestBody implements AsyncIterable<Buffer> {
  readonly #source: AsyncIterable<Buffer>;
  readonly #limit: number;
  #iterator: AsyncIterator<Buffer> | undefined;
  #consumed = 0;
  #ended = false;
  #tooLarge = false;
  #reading = false;

  constructor(source: AsyncIterable<Buffer>, limit: number) {
    this.#source = source;
    this.#limit = limit;
  }

  /** Bytes returned so far. */
  get bytesRead(): number {
    return this.#consumed;
  }

  /** Read the next chunk, or `undefined` at the end of the body. */
  async nextChunk(): Promise<Buffer | undefined> {
    if (this.#tooLarge) {
      throw new RequestBodyTooLargeError();
    }
    if (this.#ended) {
      return undefined;
    }
    if (this.#reading) {
      throw new Error("request body is already being read");
    }
    this.#reading = true;
    try {
      this.#iterator ??= this.#source[Symbol.asyncIterator]();
      const result = await this.#iterator.next();
      if (result.done) {
        this.#ended = true;
        return undefined;
      }
      const chunk = Buffer.isBuffer(result.value)
        ? result.value
        : Buffer.from(result.value);
      this.#consumed += chunk.length;
      if (this.#consumed > this.#limit) {
        this.#tooLarge = true;
        throw new RequestBodyTooLargeError();
      }
      return chunk;
    } finally {
      this.#reading = false;
    }
  }

  /** Read the complete remaining body into memory. */
  async readToEnd(): Promise<Buffer> {
    const chunks: Buffer[] = [];
    let length = 0;
    for (;;) {
      const chunk = await this.nextChunk();
      if (chunk === undefined) {
        break;
      }
      chunks.push(chunk);
      length += chunk.length;
    }
    return chunks.length === 1 ? chunks[0] : Buffer.concat(chunks, length);
  }

  async *[Symbol.asyncIterator](): AsyncIterator<Buffer> {
    for (;;) {
      const chunk = await this.nextChunk();
      if (chunk === undefined) {
        return;
      }
      yield chunk;
    }
  }
}
