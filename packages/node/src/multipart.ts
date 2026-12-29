import { Buffer } from "node:buffer";
import { randomUUID } from "node:crypto";
import {
  createReadStream,
  createWriteStream,
  mkdtempSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { readFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { Readable } from "node:stream";

import busboy from "busboy";

import { addValue } from "./target.js";

/** One decoded multipart file part. */
export class UploadedFile {
  /** Form field name. */
  readonly fieldName: string;
  /** Client-provided filename, when present. */
  readonly fileName: string | undefined;
  /** Part content type, when present. */
  readonly contentType: string | undefined;
  /** File size in bytes. */
  readonly size: number;
  readonly #buffer: Buffer | undefined;
  readonly #path: string | undefined;

  constructor(
    fieldName: string,
    fileName: string | undefined,
    contentType: string | undefined,
    size: number,
    buffer: Buffer | undefined,
    path: string | undefined,
  ) {
    this.fieldName = fieldName;
    this.fileName = fileName;
    this.contentType = contentType;
    this.size = size;
    this.#buffer = buffer;
    this.#path = path;
  }

  /** Whether the file was spooled to a temporary file. */
  get spilled(): boolean {
    return this.#path !== undefined;
  }

  /** The in-memory contents, when the upload stayed under the memory threshold. */
  get buffer(): Buffer | undefined {
    return this.#buffer;
  }

  /** The temporary file path while the request is active, when spooled. */
  get path(): string | undefined {
    return this.#path;
  }

  /** Read the complete file contents. */
  async readAll(): Promise<Buffer> {
    if (this.#buffer !== undefined) {
      return this.#buffer;
    }
    if (this.#path !== undefined) {
      return readFile(this.#path);
    }
    throw new Error("upload has no backing data");
  }

  /** Open a readable stream for the file. */
  createReadStream(): Readable {
    if (this.#buffer !== undefined) {
      return Readable.from([this.#buffer]);
    }
    if (this.#path !== undefined) {
      return createReadStream(this.#path);
    }
    throw new Error("upload has no backing data");
  }
}

/** Text fields decoded from a multipart form. */
export type RawMultipartFields = Record<string, string | string[]>;

/** File fields decoded from a multipart form. */
export type RawMultipartFiles = Record<string, UploadedFile | UploadedFile[]>;

/** Configurable multipart parsing limits. */
export interface MultipartLimits {
  /** Maximum complete multipart body. Defaults to the server body limit. */
  maxTotalBytes?: number;
  /** Maximum size of one file part. Defaults to the smaller of 16 MiB and the body limit. */
  maxPartBytes?: number;
  /** Maximum size of one non-file field. Defaults to 1 MiB. */
  maxFieldBytes?: number;
  /** Maximum number of fields plus files. Defaults to 64. */
  maxParts?: number;
  /** Files at or below this size stay in memory. Defaults to 256 KiB. */
  memoryThresholdBytes?: number;
}

/** Fully resolved multipart limits. */
export interface ResolvedMultipartLimits {
  maxTotalBytes: number;
  maxPartBytes: number;
  maxFieldBytes: number;
  maxParts: number;
  memoryThresholdBytes: number;
}

/** Result of parsing one multipart body. */
export interface MultipartParseResult {
  fields: RawMultipartFields;
  files: RawMultipartFiles;
  /** Temporary directory holding spooled files, when any file spilled. */
  tempDirectory?: string;
}

/** A malformed or over-limit multipart body. */
export class MultipartError extends Error {
  readonly status: 400 | 413;
  readonly title: string;

  constructor(status: 400 | 413, title: string, message: string) {
    super(message);
    this.name = "MultipartError";
    this.status = status;
    this.title = title;
  }
}

export function resolveMultipartLimits(
  input: MultipartLimits | undefined,
  bodyLimitBytes: number,
): ResolvedMultipartLimits {
  if (
    input !== undefined &&
    (typeof input !== "object" || input === null || Array.isArray(input))
  ) {
    throw new TypeError("multipartLimits must be an object");
  }
  const options = input ?? {};
  return {
    maxTotalBytes: positiveLimit(
      "multipartLimits.maxTotalBytes",
      options.maxTotalBytes,
      bodyLimitBytes,
    ),
    maxPartBytes: positiveLimit(
      "multipartLimits.maxPartBytes",
      options.maxPartBytes,
      Math.min(bodyLimitBytes, 16 * 1024 * 1024),
    ),
    maxFieldBytes: positiveLimit(
      "multipartLimits.maxFieldBytes",
      options.maxFieldBytes,
      1024 * 1024,
    ),
    maxParts: positiveLimit(
      "multipartLimits.maxParts",
      options.maxParts,
      64,
    ),
    memoryThresholdBytes: positiveLimit(
      "multipartLimits.memoryThresholdBytes",
      options.memoryThresholdBytes,
      256 * 1024,
    ),
  };
}

function positiveLimit(
  name: string,
  value: number | undefined,
  fallback: number,
): number {
  if (value === undefined) {
    return fallback;
  }
  if (!Number.isSafeInteger(value) || value < 1) {
    throw new RangeError(`${name} must be a positive safe integer`);
  }
  return value;
}

/** Parse a buffered multipart/form-data body. */
export async function parseMultipart(
  body: Buffer,
  contentType: string,
  limits: ResolvedMultipartLimits,
): Promise<MultipartParseResult> {
  if (body.length > limits.maxTotalBytes) {
    throw new MultipartError(
      413,
      "Payload Too Large",
      "multipart body exceeds the configured total limit",
    );
  }

  let parser: ReturnType<typeof busboy>;
  try {
    parser = busboy({
      headers: { "content-type": contentType },
      limits: {
        fieldSize: limits.maxFieldBytes,
        fields: limits.maxParts,
        files: limits.maxParts,
        fileSize: limits.maxPartBytes,
        parts: limits.maxParts,
      },
    });
  } catch {
    throw new MultipartError(
      400,
      "Bad Request",
      "malformed multipart content type",
    );
  }

  const fields: RawMultipartFields = {};
  const files = Object.create(null) as RawMultipartFiles;
  let tempDirectory: string | undefined;
  let limitError: MultipartError | undefined;
  let settled = false;

  const limitFailure = () =>
    new MultipartError(
      413,
      "Payload Too Large",
      "multipart body exceeds the configured limits",
    );

  const addFile = (name: string, file: UploadedFile) => {
    const existing = files[name];
    if (existing === undefined) {
      files[name] = file;
    } else if (Array.isArray(existing)) {
      existing.push(file);
    } else {
      files[name] = [existing, file];
    }
  };

  const cleanup = () => {
    if (tempDirectory !== undefined) {
      try {
        rmSync(tempDirectory, { recursive: true, force: true });
      } catch {
        // Best-effort cleanup of the request-owned spool directory.
      }
      tempDirectory = undefined;
    }
  };

  const settle = (error?: unknown) => {
    if (settled) {
      return;
    }
    settled = true;
    if (error !== undefined) {
      cleanup();
      rejectWith(error);
      return;
    }
    resolveWith({ fields, files, tempDirectory });
  };

  let rejectWith!: (error: unknown) => void;
  let resolveWith!: (result: MultipartParseResult) => void;
  const result = new Promise<MultipartParseResult>((resolve, reject) => {
    rejectWith = reject;
    resolveWith = resolve;
  });

  parser.on("field", (name, value, info) => {
    if (settled) {
      return;
    }
    if (info.valueTruncated) {
      limitError ??= limitFailure();
    }
    addValue(fields, name, value);
  });

  parser.on("file", (name, stream, info) => {
    if (settled) {
      stream.resume();
      return;
    }
    const chunks: Buffer[] = [];
    let size = 0;
    stream.on("data", (chunk: Buffer) => {
      size += chunk.length;
      chunks.push(chunk);
    });
    stream.on("limit", () => {
      limitError ??= limitFailure();
    });
    stream.on("error", () => {
      limitError ??= limitFailure();
    });
    stream.on("end", () => {
      if (settled) {
        return;
      }
      if (stream.truncated) {
        limitError ??= limitFailure();
      }
      const fileName =
        info.filename !== undefined && info.filename.length > 0
          ? info.filename
          : undefined;
      const contentType = info.mimeType;
      const data = chunks.length === 1 ? chunks[0] : Buffer.concat(chunks, size);
      if (size <= limits.memoryThresholdBytes) {
        addFile(
          name,
          new UploadedFile(name, fileName, contentType, size, data, undefined),
        );
        return;
      }
      if (tempDirectory === undefined) {
        tempDirectory = mkdtempSync(join(tmpdir(), "keldstone-multipart-"));
      }
      const path = join(tempDirectory, randomUUID());
      try {
        writeFileSync(path, data);
      } catch (error) {
        settle(error);
        return;
      }
      addFile(
        name,
        new UploadedFile(name, fileName, contentType, size, undefined, path),
      );
    });
  });

  const onLimit = () => {
    limitError ??= limitFailure();
  };
  parser.on("fieldsLimit", onLimit);
  parser.on("filesLimit", onLimit);
  parser.on("partsLimit", onLimit);
  parser.on("error", () => {
    settle(new MultipartError(400, "Bad Request", "malformed multipart form data"));
  });
  parser.on("close", () => {
    settle(limitError);
  });

  try {
    parser.end(body);
  } catch {
    settle(new MultipartError(400, "Bad Request", "malformed multipart form data"));
  }

  return result;
}

/**
 * Parse a multipart/form-data request stream with bounded spooling.
 *
 * The request body is consumed incrementally; file parts spill to temporary
 * files as soon as they cross the memory threshold rather than being buffered
 * until the part ends.
 */
export async function parseMultipartStream(
  source: AsyncIterable<Buffer | Uint8Array>,
  contentType: string,
  limits: ResolvedMultipartLimits,
  maxTotalBytes = limits.maxTotalBytes,
): Promise<MultipartParseResult> {
  let parser: ReturnType<typeof busboy>;
  try {
    parser = busboy({
      headers: { "content-type": contentType },
      limits: {
        fieldSize: limits.maxFieldBytes,
        fields: limits.maxParts,
        files: limits.maxParts,
        fileSize: limits.maxPartBytes,
        parts: limits.maxParts,
      },
    });
  } catch {
    throw new MultipartError(
      400,
      "Bad Request",
      "malformed multipart content type",
    );
  }

  const fields: RawMultipartFields = {};
  const files = Object.create(null) as RawMultipartFiles;
  let tempDirectory: string | undefined;
  let limitError: MultipartError | undefined;
  let settled = false;
  let closeSeen = false;
  let pendingFiles = 0;

  const maybeSettle = () => {
    if (settled) {
      return;
    }
    if (limitError !== undefined) {
      settle(limitError);
    } else if (closeSeen && pendingFiles === 0) {
      settle();
    }
  };

  const limitFailure = () =>
    new MultipartError(
      413,
      "Payload Too Large",
      "multipart body exceeds the configured limits",
    );

  const addFile = (name: string, file: UploadedFile) => {
    const existing = files[name];
    if (existing === undefined) {
      files[name] = file;
    } else if (Array.isArray(existing)) {
      existing.push(file);
    } else {
      files[name] = [existing, file];
    }
  };

  const cleanup = () => {
    if (tempDirectory !== undefined) {
      try {
        rmSync(tempDirectory, { recursive: true, force: true });
      } catch {
        // Best-effort cleanup of the request-owned spool directory.
      }
      tempDirectory = undefined;
    }
  };

  let rejectWith!: (error: unknown) => void;
  let resolveWith!: (result: MultipartParseResult) => void;
  const result = new Promise<MultipartParseResult>((resolve, reject) => {
    rejectWith = reject;
    resolveWith = resolve;
  });

  const settle = (error?: unknown) => {
    if (settled) {
      return;
    }
    settled = true;
    if (error !== undefined) {
      cleanup();
      rejectWith(error);
      return;
    }
    resolveWith({ fields, files, tempDirectory });
  };

  parser.on("field", (name, value, info) => {
    if (settled) {
      return;
    }
    if (info.valueTruncated) {
      limitError ??= limitFailure();
    }
    addValue(fields, name, value);
  });

  parser.on("file", (name, stream, info) => {
    if (settled) {
      stream.resume();
      return;
    }
    pendingFiles += 1;
    const chunks: Buffer[] = [];
    let size = 0;
    let path: string | undefined;
    let writeStream: ReturnType<typeof createWriteStream> | undefined;
    let fileEnded = false;

    const ensureSpill = () => {
      if (path !== undefined) {
        return;
      }
      if (tempDirectory === undefined) {
        tempDirectory = mkdtempSync(join(tmpdir(), "keldstone-multipart-"));
      }
      path = join(tempDirectory, randomUUID());
      writeStream = createWriteStream(path);
      writeStream.on("error", (error) => {
        settle(error);
      });
      for (const chunk of chunks) {
        writeStream.write(chunk);
      }
      chunks.length = 0;
    };

    const writeChunk = (chunk: Buffer) => {
      if (writeStream === undefined) {
        chunks.push(chunk);
        return;
      }
      if (!writeStream.write(chunk)) {
        stream.pause();
        writeStream.once("drain", () => stream.resume());
      }
    };

    const finishFile = () => {
      if (settled || fileEnded) {
        return;
      }
      fileEnded = true;
      if (stream.truncated) {
        limitError ??= limitFailure();
      }
      const fileName =
        info.filename !== undefined && info.filename.length > 0
          ? info.filename
          : undefined;
      const fileContentType = info.mimeType;
      if (path === undefined) {
        const data = chunks.length === 1 ? chunks[0] : Buffer.concat(chunks, size);
        addFile(
          name,
          new UploadedFile(
            name,
            fileName,
            fileContentType,
            size,
            data,
            undefined,
          ),
        );
        pendingFiles -= 1;
        maybeSettle();
        return;
      }
      addFile(
        name,
        new UploadedFile(
          name,
          fileName,
          fileContentType,
          size,
          undefined,
          path,
        ),
      );
      pendingFiles -= 1;
      maybeSettle();
    };

    stream.on("data", (chunk: Buffer) => {
      if (settled || fileEnded) {
        return;
      }
      size += chunk.length;
      if (path === undefined && size > limits.memoryThresholdBytes) {
        ensureSpill();
      }
      writeChunk(chunk);
    });
    stream.on("limit", () => {
      limitError ??= limitFailure();
    });
    stream.on("error", () => {
      limitError ??= limitFailure();
    });
    stream.on("end", () => {
      if (settled || fileEnded) {
        return;
      }
      if (writeStream !== undefined) {
        const current = writeStream;
        current.end(finishFile);
      } else {
        finishFile();
      }
    });
  });

  const onLimit = () => {
    limitError ??= limitFailure();
  };
  parser.on("fieldsLimit", onLimit);
  parser.on("filesLimit", onLimit);
  parser.on("partsLimit", onLimit);
  parser.on("error", () => {
    settle(
      new MultipartError(400, "Bad Request", "malformed multipart form data"),
    );
  });
  parser.on("close", () => {
    closeSeen = true;
    maybeSettle();
  });

  void (async () => {
    let total = 0;
    try {
      for await (const chunk of source) {
        if (settled) {
          return;
        }
        const buffer = Buffer.isBuffer(chunk) ? chunk : Buffer.from(chunk);
        total += buffer.length;
        if (total > maxTotalBytes) {
          settle(
            new MultipartError(
              413,
              "Payload Too Large",
              "multipart body exceeds the configured total limit",
            ),
          );
          return;
        }
        if (!parser.write(buffer)) {
          await new Promise<void>((resolve) => {
            const release = () => {
              parser.off("drain", release);
              parser.off("close", release);
              resolve();
            };
            parser.once("drain", release);
            parser.once("close", release);
          });
        }
      }
      if (!settled) {
        parser.end();
      }
    } catch (error) {
      settle(
        error instanceof MultipartError ||
          (error instanceof Error &&
            error.name === "RequestDecompressionError")
          ? error
          : new MultipartError(400, "Bad Request", "malformed multipart form data"),
      );
    }
  })();

  return result;
}
