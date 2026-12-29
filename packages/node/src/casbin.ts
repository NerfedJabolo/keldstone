import { AuthorizationError, type Principal } from "./auth.js";
import type { RouteGuard } from "./types.js";

/** Application-owned Apache Casbin enforcer subset used by the adapter. */
export interface CasbinEnforcer {
  enforce(...parameters: unknown[]): Promise<boolean> | boolean;
}

/**
 * Casbin-backed Keldstone authorizer.
 *
 * Policy loading, adapters, and updates remain application-owned. The adapter
 * maps `(subject, route template or path, method)` to `enforcer.enforce` and
 * fails closed: false or a thrown enforcer error becomes 403, while a missing
 * principal becomes 401.
 */
export class CasbinAuthorizer {
  readonly #enforcer: CasbinEnforcer;

  constructor(enforcer: CasbinEnforcer) {
    if (
      typeof enforcer !== "object" ||
      enforcer === null ||
      typeof enforcer.enforce !== "function"
    ) {
      throw new TypeError("Casbin enforcer must expose enforce()");
    }
    this.#enforcer = enforcer;
  }

  /** Throws an AuthorizationError unless the principal is allowed. */
  async authorize(
    principal: Principal | undefined,
    object: string,
    method: string,
  ): Promise<void> {
    if (principal === undefined) {
      throw AuthorizationError.unauthenticated();
    }
    let allowed = false;
    try {
      allowed = await this.#enforcer.enforce(principal.subject, object, method);
    } catch {
      allowed = false;
    }
    if (allowed !== true) {
      throw AuthorizationError.forbidden();
    }
  }

  /** Route guard using the matched route template, falling back to the path. */
  guard(): RouteGuard {
    return async (context) => {
      await this.authorize(
        context.principal,
        context.routeTemplate ?? context.path,
        context.method,
      );
    };
  }
}

/** Create a route guard from a Casbin authorizer or enforcer. */
export function casbinGuard(
  authorizer: CasbinAuthorizer | CasbinEnforcer,
): RouteGuard {
  const wrapped =
    authorizer instanceof CasbinAuthorizer
      ? authorizer
      : new CasbinAuthorizer(authorizer);
  return wrapped.guard();
}
