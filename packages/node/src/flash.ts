import { Buffer } from "node:buffer";

import type { Session } from "./sessions.js";

/** Reserved session key for pending flash messages. */
export const FLASH_SESSION_KEY = "__keldstone_flash";

/** Flash message bounds. */
export interface FlashOptions {
  /** Maximum pending messages per direction. Defaults to 8. */
  maxMessages?: number;
  /** Maximum UTF-8 byte length of one message. Defaults to 4096. */
  maxMessageBytes?: number;
}

/** Server option; `true` uses the default bounds. */
export type FlashSetting = boolean | FlashOptions;

interface FlashLimits {
  maxMessages: number;
  maxMessageBytes: number;
}

/** A flash operation failed or exceeded the configured bounds. */
export type FlashErrorCode =
  | "too_many_messages"
  | "message_too_large";

export class FlashError extends Error {
  readonly code: FlashErrorCode;
  readonly maxMessages?: number;
  readonly maxMessageBytes?: number;

  constructor(
    code: FlashErrorCode,
    message: string,
    limits: { maxMessages?: number; maxMessageBytes?: number } = {},
  ) {
    super(message);
    this.name = "FlashError";
    this.code = code;
    this.maxMessages = limits.maxMessages;
    this.maxMessageBytes = limits.maxMessageBytes;
  }
}

function resolveLimits(input: FlashSetting): FlashLimits {
  if (input === true) {
    return { maxMessages: 8, maxMessageBytes: 4096 };
  }
  if (typeof input !== "object" || input === null || Array.isArray(input)) {
    throw new TypeError("flash must be a boolean or object");
  }
  const validate = (value: number | undefined, fallback: number, name: string) => {
    if (value === undefined) {
      return fallback;
    }
    if (!Number.isSafeInteger(value) || value < 0) {
      throw new TypeError(`flash.${name} must be a non-negative safe integer`);
    }
    return value;
  };
  return {
    maxMessages: validate(input.maxMessages, 8, "maxMessages"),
    maxMessageBytes: validate(
      input.maxMessageBytes,
      4096,
      "maxMessageBytes",
    ),
  };
}

/** Request-scoped one-shot flash messages. */
export class FlashMessages {
  readonly #incoming: string[];
  readonly #outgoing: string[] = [];
  readonly #limits: FlashLimits;

  /** @internal */
  constructor(incoming: string[], limits: FlashLimits) {
    this.#incoming = incoming;
    this.#limits = limits;
  }

  /** Incoming messages removed from the session for this request. */
  messages(): string[] {
    return [...this.#incoming];
  }

  /** Alias for `messages()`. */
  incoming(): string[] {
    return this.messages();
  }

  get length(): number {
    return this.#incoming.length;
  }

  get isEmpty(): boolean {
    return this.#incoming.length === 0;
  }

  /** Queue one outgoing flash message. */
  push(message: string): void {
    if (typeof message !== "string") {
      throw new TypeError("flash messages must be strings");
    }
    if (Buffer.byteLength(message, "utf8") > this.#limits.maxMessageBytes) {
      throw new FlashError(
        "message_too_large",
        `flash message exceeds ${this.#limits.maxMessageBytes} bytes`,
        { maxMessageBytes: this.#limits.maxMessageBytes },
      );
    }
    if (this.#outgoing.length >= this.#limits.maxMessages) {
      throw new FlashError(
        "too_many_messages",
        `flash message limit reached (${this.#limits.maxMessages} messages)`,
        { maxMessages: this.#limits.maxMessages },
      );
    }
    this.#outgoing.push(message);
  }

  /** @internal */
  outgoing(): string[] {
    return [...this.#outgoing];
  }
}

/** Session-backed flash middleware state. */
export class FlashManager {
  readonly #limits: FlashLimits;

  constructor(input: FlashSetting) {
    this.#limits = resolveLimits(input);
  }

  /** Consume incoming messages and create request-scoped flash state. */
  open(session: Session): FlashMessages {
    const raw = session.get(FLASH_SESSION_KEY);
    if (raw === undefined) {
      return new FlashMessages([], this.#limits);
    }
    session.remove(FLASH_SESSION_KEY);
    if (
      !Array.isArray(raw) ||
      raw.some((message) => typeof message !== "string")
    ) {
      return new FlashMessages([], this.#limits);
    }
    const incoming = (raw as string[])
      .filter(
        (message) =>
          Buffer.byteLength(message, "utf8") <= this.#limits.maxMessageBytes,
      )
      .slice(0, this.#limits.maxMessages);
    return new FlashMessages(incoming, this.#limits);
  }

  /** Write outgoing messages back to the session after the inner pipeline. */
  finish(session: Session, flash: FlashMessages): void {
    const outgoing = flash.outgoing();
    if (outgoing.length === 0 || session.isDestroyed()) {
      return;
    }
    session.remove(FLASH_SESSION_KEY);
    session.set(FLASH_SESSION_KEY, outgoing);
  }
}
