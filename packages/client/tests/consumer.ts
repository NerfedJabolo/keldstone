import { createClient, KeldstoneError } from "./client.js";
import type {
  GetUserInput,
  GetUserResponse,
  CreateUserInput,
  CreateUserResponse,
} from "./client.js";

const client = createClient({ baseUrl: "http://example.test" });

async function use() {
  const input: GetUserInput = { id: 1, tags: ["a"], verbose: true };
  const user: GetUserResponse = await client.getUser(input);
  const name: string = user.name;
  const email: string | null | undefined = user.email;
  const roles: Array<"Admin" | "Member"> = user.roles;
  const status = user.status;
  if (status.kind === "active") {
    const since: number = status.since;
    void since;
  } else {
    const reason: string | null | undefined = status.reason;
    void reason;
  }

  // @ts-expect-error id is required
  await client.getUser({});
  // @ts-expect-error id must be a number
  await client.getUser({ id: "1" });

  const createInput: CreateUserInput = { draft: { name: "Ada" } };
  const created: CreateUserResponse = await client.createUser(createInput);
  const createdName: string = created.name;
  await client.deleteUser({ id: 1 });
  // @ts-expect-error deleteUser requires an input object
  await client.deleteUser();
  await client.getEmpty();

  let captured: KeldstoneError | undefined;
  try {
    await client.getUser({ id: 1 });
  } catch (error) {
    if (error instanceof KeldstoneError) {
      captured = error;
    }
  }

  void name;
  void email;
  void roles;
  void createdName;
  void captured;
  return client;
}

void use;

