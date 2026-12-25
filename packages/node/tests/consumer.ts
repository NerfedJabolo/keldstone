import { z } from "zod";

import {
  createServer,
  HttpError,
  json,
  problem,
  text,
} from "../dist/index.js";

const server = createServer();

server.get("/users/{id}", {
  params: z.object({ id: z.coerce.number() }),
  query: z.object({ verbose: z.coerce.boolean().optional() }),
  handler: (ctx) => {
    const id: number = ctx.params.id;
    const verbose: boolean | undefined = ctx.query.verbose;
    // @ts-expect-error params.id is inferred as a number
    const wrongId: string = ctx.params.id;
    // @ts-expect-error query.verbose is inferred as boolean | undefined
    const wrongVerbose: string = ctx.query.verbose;
    void wrongId;
    void wrongVerbose;
    return json({ id, verbose });
  },
});

server.post("/users", {
  body: z.object({ name: z.string() }),
  handler: async (ctx) => {
    const name: string = ctx.body.name;
    // @ts-expect-error body.name is inferred as a string
    const wrongName: number = ctx.body.name;
    void wrongName;
    return json({ name }, { status: 201 });
  },
});

server.get("/plain/{id}", (ctx) => {
  const id: string = ctx.params.id;
  const query: string | string[] = ctx.query.flag;
  void query;
  return text(id);
});

// @ts-expect-error route options require a handler
server.get("/invalid", { query: z.object({}) });

server.get("/http-error", () => {
  throw new HttpError(404, "Not Found", "missing");
});
const explicitProblem = problem(409, "Conflict");
void explicitProblem;
