import test from "node:test";
import assert from "node:assert/strict";

import {
  mutationEnabled,
  mutationHeaders,
  workbenchViews,
} from "../../assets/modules/workbench.js";
import {
  buildWebhookDeliveriesQuery,
  webhookDeliveryCanRedeliver,
  webhookStatusTone,
} from "../../assets/modules/webhooks.js";
import {
  auditOutcomeTone,
  buildAuditQuery,
  formatAuditActor,
} from "../../assets/modules/audit.js";
import { flagSummary, flagsMutationEnabled } from "../../assets/modules/flags.js";
import { migrationStateTone, migrationSummary } from "../../assets/modules/migrations.js";

test("workbench tabs are hidden when their provider is not configured", () => {
  const meta = {
    features: {
      mutations: { enabled: true, csrfHeader: "x-panel-csrf", csrfToken: "token" },
      webhooks: { supported: true, configured: true, mutable: true },
      audit: { supported: true, configured: false },
      flags: { supported: true, configured: true, mutable: false },
      migrations: { supported: true, configured: true },
    },
  };
  const views = workbenchViews(meta);
  assert.deepEqual(
    views.map((view) => view.view),
    ["webhooks", "flags", "migrations"],
  );
  assert.equal(views.find((view) => view.view === "webhooks").mutable, true);
  assert.equal(views.find((view) => view.view === "flags").mutable, false);
  assert.deepEqual(workbenchViews({ features: {} }), []);
  assert.deepEqual(workbenchViews(null), []);
  assert.equal(mutationEnabled(meta), true);
  assert.equal(mutationEnabled({ features: { mutations: { enabled: false } } }), false);
});

test("mutation headers come only from an enabled panel token", () => {
  assert.deepEqual(
    mutationHeaders({
      features: { mutations: { enabled: true, csrfHeader: "x-panel-csrf", csrfToken: "token" } },
    }),
    { "x-panel-csrf": "token" },
  );
  assert.deepEqual(
    mutationHeaders({
      features: { mutations: { enabled: false, csrfHeader: "x-panel-csrf", csrfToken: "token" } },
    }),
    {},
  );
  assert.deepEqual(
    mutationHeaders({ features: { mutations: { enabled: true, csrfToken: "" } } }),
    {},
  );
  assert.deepEqual(mutationHeaders(null), {});
});

test("webhook helpers build bounded queries and redelivery state", () => {
  assert.equal(
    buildWebhookDeliveriesQuery({
      status: "dead_lettered",
      endpoint: "wh_ep_1",
      limit: 25,
      offset: 50,
    }),
    "status=dead_lettered&endpoint=wh_ep_1&limit=25&offset=50",
  );
  assert.equal(
    buildWebhookDeliveriesQuery({ status: "", endpoint: "", limit: 10, offset: 0 }),
    "limit=10",
  );
  assert.equal(buildWebhookDeliveriesQuery(), "");
  assert.equal(webhookStatusTone("succeeded"), "ok");
  assert.equal(webhookStatusTone("failed"), "warn");
  assert.equal(webhookStatusTone("queued"), "warn");
  assert.equal(webhookStatusTone("dead_lettered"), "error");
  assert.equal(webhookStatusTone("other"), "");
  assert.equal(webhookDeliveryCanRedeliver({ status: "dead_lettered" }), true);
  assert.equal(webhookDeliveryCanRedeliver({ status: "queued" }), false);
  assert.equal(webhookDeliveryCanRedeliver(null), false);
});

test("audit helpers build queries and format safe actor labels", () => {
  assert.equal(
    buildAuditQuery({
      action: "invoice.paid",
      actorKind: "user",
      outcome: "success",
      limit: 50,
      afterTimestamp: 100,
      afterId: "evt-1",
      order: "oldest_first",
      requestId: "",
    }),
    "action=invoice.paid&actorKind=user&outcome=success&order=oldest_first&limit=50&afterTimestamp=100&afterId=evt-1",
  );
  assert.equal(buildAuditQuery(), "");
  assert.equal(auditOutcomeTone("success"), "ok");
  assert.equal(auditOutcomeTone("denied"), "warn");
  assert.equal(auditOutcomeTone("failure"), "error");
  assert.equal(auditOutcomeTone("unknown"), "");
  assert.equal(formatAuditActor({ kind: "user", id: "user-1" }), "user user-1");
  assert.equal(formatAuditActor({ kind: "system" }), "system");
  assert.equal(formatAuditActor(null), "unknown");
});

test("flag helpers summarize metadata without subject lists", () => {
  assert.equal(
    flagSummary({
      default: false,
      rolloutPercentage: 25,
      allowCount: 2,
      denyCount: 1,
    }),
    "default off · rollout 25% · 2 allow · 1 deny",
  );
  assert.equal(
    flagSummary({ default: true, rolloutPercentage: null, allowCount: 0, denyCount: 0 }),
    "default on · 0 allow · 0 deny",
  );
  assert.equal(flagsMutationEnabled({ mutations: { enabled: true } }), true);
  assert.equal(flagsMutationEnabled({ mutations: { enabled: false } }), false);
  assert.equal(flagsMutationEnabled({}), false);
});

test("migration helpers summarize report state", () => {
  assert.equal(migrationStateTone("applied"), "ok");
  assert.equal(migrationStateTone("pending"), "warn");
  assert.equal(migrationStateTone("dirty"), "error");
  assert.equal(migrationStateTone("missing"), "error");
  assert.equal(migrationStateTone("mismatch"), "error");
  assert.equal(migrationStateTone("unknown"), "");
  assert.equal(
    migrationSummary({ upToDate: false, verified: false, pending: [1, 2], dirty: 3 }),
    "not up to date · unverified · 2 pending · dirty 3",
  );
  assert.equal(
    migrationSummary({ upToDate: true, verified: true, pending: [], dirty: null }),
    "up to date · verified",
  );
});
