/** A cloneable cooperative cancellation signal. */
export class CancellationToken {
  readonly #controller: AbortController;

  constructor(controller: AbortController = new AbortController()) {
    this.#controller = controller;
  }

  /** Abort signal shared with the request cancellation path. */
  get signal(): AbortSignal {
    return this.#controller.signal;
  }

  /** Trigger cancellation for every observer of this token. */
  cancel(): void {
    this.#controller.abort();
  }

  /** Whether cancellation has already been triggered. */
  isCancelled(): boolean {
    return this.#controller.signal.aborted;
  }

  /** Resolve when the token is cancelled. */
  cancelled(): Promise<void> {
    if (this.#controller.signal.aborted) {
      return Promise.resolve();
    }
    return new Promise((resolve) => {
      this.#controller.signal.addEventListener("abort", () => resolve(), {
        once: true,
      });
    });
  }

  /** Throw when the token is already cancelled. */
  throwIfCancelled(): void {
    if (this.#controller.signal.aborted) {
      throw new Error("operation cancelled");
    }
  }
}
