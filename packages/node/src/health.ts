import { json, type RouteResponse } from "./response.js";

/** A synchronous or asynchronous readiness check. */
export type HealthCheck = () => boolean | Promise<boolean>;

/** Readiness checks and liveness/readiness response builders. */
export class Health {
  readonly #checks: [string, HealthCheck][] = [];

  /** Add a named readiness check. Checks failing or throwing are false. */
  check(name: string, check: HealthCheck): this {
    if (typeof name !== "string") {
      throw new TypeError("health check name must be a string");
    }
    if (typeof check !== "function") {
      throw new TypeError("health check must be a function");
    }
    this.#checks.push([name, check]);
    return this;
  }

  /** Whether every configured check currently passes. */
  async isReady(): Promise<boolean> {
    for (const [, check] of this.#checks) {
      if (!(await runCheck(check))) {
        return false;
      }
    }
    return true;
  }

  /** Build the readiness response. */
  async readinessResponse(): Promise<RouteResponse> {
    const checks: Record<string, boolean> = {};
    let ready = true;
    for (const [name, check] of this.#checks) {
      const passed = await runCheck(check);
      ready &&= passed;
      checks[name] = passed;
    }
    return json(
      {
        status: ready ? "ok" : "unavailable",
        checks,
      },
      {
        status: ready ? 200 : 503,
        headers: { "cache-control": "no-store" },
      },
    );
  }

  /** Build the liveness response. */
  static livenessResponse(): RouteResponse {
    return json(
      { status: "ok" },
      { headers: { "cache-control": "no-store" } },
    );
  }
}

async function runCheck(check: HealthCheck): Promise<boolean> {
  try {
    return Boolean(await check());
  } catch {
    return false;
  }
}
