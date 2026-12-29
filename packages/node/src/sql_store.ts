import type { SessionRecord, SessionStore } from "./sessions.js";

/** The fixed SQL table expected by `SqlSessionStore`. */
export const SQL_SESSIONS_TABLE = "keldstone_sessions";

/** Portable DDL for the sessions table (SQLite, PostgreSQL, and MySQL). */
export const CREATE_SESSIONS_TABLE_SQL =
  "CREATE TABLE IF NOT EXISTS keldstone_sessions (" +
  "id VARCHAR(255) PRIMARY KEY NOT NULL, " +
  "data TEXT NOT NULL, " +
  "expires_at BIGINT NOT NULL)";

/** Placeholder style used by the application's SQL driver. */
export type SqlSessionDialect = "postgres" | "mysql" | "sqlite";

/** One query result from an application-owned SQL driver adapter. */
export interface SqlSessionQueryResult<Row> {
  rows: readonly Row[];
}

/**
 * A minimal SQL driver adapter.
 *
 * Applications wrap their own driver (for example `pg`, `mysql2`, or
 * `better-sqlite3`). `transaction` is optional, but supplying it preserves the
 * Rust store's atomic delete-then-insert save behavior.
 */
export interface SqlSessionClient {
  query<Row = Record<string, unknown>>(
    sql: string,
    params: readonly unknown[],
  ): Promise<SqlSessionQueryResult<Row>> | SqlSessionQueryResult<Row>;
  transaction?<T>(
    callback: (client: SqlSessionClient) => Promise<T>,
  ): Promise<T>;
}

/** Options for `SqlSessionStore`. */
export interface SqlSessionStoreOptions {
  client: SqlSessionClient;
  /** SQL placeholder style. Defaults to PostgreSQL (`$1`, `$2`, ...). */
  dialect?: SqlSessionDialect;
}

interface SessionRow {
  data: unknown;
  expires_at: unknown;
}

/**
 * SQL-backed server session storage using the fixed `keldstone_sessions` table.
 *
 * The store mirrors `keldstone_sqlx::SqlxSessionStore`: expired rows are
 * invisible to `load`, saving deletes the previous row and inserts the new one,
 * and `purgeExpired()` removes stale rows. Applications own migrations and
 * should run `CREATE_SESSIONS_TABLE_SQL` before serving sessions.
 */
export class SqlSessionStore implements SessionStore {
  readonly #client: SqlSessionClient;
  readonly #dialect: SqlSessionDialect;

  constructor(options: SqlSessionStoreOptions) {
    if (
      typeof options !== "object" ||
      options === null ||
      Array.isArray(options)
    ) {
      throw new TypeError("SQL session store options must be an object");
    }
    if (typeof options.client?.query !== "function") {
      throw new TypeError("SQL session store client must expose query()");
    }
    if (
      options.dialect !== undefined &&
      options.dialect !== "postgres" &&
      options.dialect !== "mysql" &&
      options.dialect !== "sqlite"
    ) {
      throw new TypeError(
        "SQL session store dialect must be postgres, mysql, or sqlite",
      );
    }
    this.#client = options.client;
    this.#dialect = options.dialect ?? "postgres";
  }

  async load(id: string): Promise<SessionRecord | undefined> {
    let result: SqlSessionQueryResult<SessionRow>;
    try {
      result = await this.#client.query<SessionRow>(
        `SELECT data, expires_at FROM ${SQL_SESSIONS_TABLE} WHERE id = ${this.#placeholder(1)}`,
        [id],
      );
    } catch (error) {
      throw this.#storeError("load", error);
    }
    const row = result.rows[0];
    if (row === undefined) {
      return undefined;
    }
    const expiresAt = Number(row.expires_at);
    if (!Number.isFinite(expiresAt) || expiresAt <= Date.now()) {
      return undefined;
    }
    let data: unknown;
    try {
      const encoded =
        typeof row.data === "string"
          ? row.data
          : Buffer.isBuffer(row.data)
            ? row.data.toString("utf8")
            : String(row.data);
      data = JSON.parse(encoded);
    } catch (error) {
      throw new Error(
        `SQL session store load failed: session data is not valid JSON: ${String(error)}`,
      );
    }
    if (typeof data !== "object" || data === null || Array.isArray(data)) {
      throw new Error(
        "SQL session store load failed: session data must be a JSON object",
      );
    }
    return {
      data: data as Record<string, unknown>,
      expiresAt,
    };
  }

  async save(id: string, record: SessionRecord): Promise<void> {
    let encoded: string;
    try {
      encoded = JSON.stringify(record.data);
    } catch (error) {
      throw new Error(
        `SQL session store save failed: could not encode session data: ${String(error)}`,
      );
    }
    if (!Number.isFinite(record.expiresAt)) {
      throw new TypeError("SQL session expiry must be a finite number");
    }
    const expiresAt = Math.trunc(record.expiresAt);
    const deleteSql = `DELETE FROM ${SQL_SESSIONS_TABLE} WHERE id = ${this.#placeholder(1)}`;
    const insertSql = `INSERT INTO ${SQL_SESSIONS_TABLE} (id, data, expires_at) VALUES (${this.#placeholder(1)}, ${this.#placeholder(2)}, ${this.#placeholder(3)})`;
    try {
      if (this.#client.transaction !== undefined) {
        await this.#client.transaction(async (client) => {
          await client.query(deleteSql, [id]);
          await client.query(insertSql, [id, encoded, expiresAt]);
        });
      } else {
        await this.#client.query(deleteSql, [id]);
        await this.#client.query(insertSql, [id, encoded, expiresAt]);
      }
    } catch (error) {
      throw this.#storeError("save", error);
    }
  }

  async delete(id: string): Promise<void> {
    try {
      await this.#client.query(
        `DELETE FROM ${SQL_SESSIONS_TABLE} WHERE id = ${this.#placeholder(1)}`,
        [id],
      );
    } catch (error) {
      throw this.#storeError("delete", error);
    }
  }

  /** Remove rows whose expiry is at or before the current time. */
  async purgeExpired(): Promise<void> {
    try {
      await this.#client.query(
        `DELETE FROM ${SQL_SESSIONS_TABLE} WHERE expires_at <= ${this.#placeholder(1)}`,
        [Date.now()],
      );
    } catch (error) {
      throw this.#storeError("purge", error);
    }
  }

  #placeholder(position: number): string {
    return this.#dialect === "postgres" ? `$${position}` : "?";
  }

  #storeError(operation: string, error: unknown): Error {
    return new Error(
      `SQL session store ${operation} failed: ${error instanceof Error ? error.message : String(error)}`,
    );
  }
}
