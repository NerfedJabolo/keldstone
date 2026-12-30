import { createClient, KeldstoneError } from "./api-client.js";
import type {
  CreateWidgetInput,
  CreateWidgetResponse,
  GetWidgetInput,
  GetWidgetResponse,
} from "./api-client.js";

const api = createClient({ baseUrl: "http://example.test" });

async function use() {
  const input: GetWidgetInput = { id: 1, verbose: true };
  const widget: GetWidgetResponse = await api.getWidget(input);
  const name: string = widget.name;
  const status: "active" | "archived" = widget.status;
  const tags: string[] = widget.tags;

  const createInput: CreateWidgetInput = {
    draft: { name: "Created", tags: ["a"] },
  };
  const created: CreateWidgetResponse = await api.createWidget(createInput);
  await api.deleteWidget({ id: created.id });

  // @ts-expect-error id is required
  await api.getWidget({});
  // @ts-expect-error id must be a number
  await api.getWidget({ id: "1" });
  // @ts-expect-error createWidget requires a draft
  await api.createWidget({});
  // @ts-expect-error draft.name is required
  await api.createWidget({ draft: {} });
  // @ts-expect-error status is a closed union
  const invalidStatus: "active" | "archived" = "paused";

  let error: KeldstoneError | undefined;
  try {
    await api.getWidget({ id: 1 });
  } catch (caught) {
    if (caught instanceof KeldstoneError) {
      error = caught;
    }
  }

  void name;
  void status;
  void tags;
  void invalidStatus;
  void error;
  return api;
}

void use;

