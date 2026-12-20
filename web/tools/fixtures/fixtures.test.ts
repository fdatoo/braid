// @vitest-environment node

import { createServer } from "node:http";
import { once } from "node:events";
import { expect, onTestFinished, test, vi } from "vitest";
import generated from "../../src/api/openapi.json";
import { createApiClient } from "../../src/api/client";
import { canvas, canvasEvents, createOperations, fixtureSetupToken } from "./canvas.mjs";
import { fixtureMiddleware } from "./server.mjs";

const repos = "/api/v1/repos/jonas";
const repo = `${repos}/braid`;
const events = "/api/v1/events";
const requestId = {
  "X-Request-Id": { $ref: "#/components/headers/RequestId" },
};
const json = (schema: object) => ({ "application/json": { schema } });
const response = (schema: object) => ({
  description: "Success.",
  content: json(schema),
  headers: requestId,
});
const errorResponse = { $ref: "#/components/responses/ApiError" };
const repoView = { $ref: "#/components/schemas/Repository" };

// These routes exercise the shapes that do not exist in the generated M0 API.
const document = {
  ...generated,
  components: {
    ...generated.components,
    schemas: {
      ...generated.components.schemas,
      "Input.RepositoryEdit": {
        type: "object",
        required: ["description"],
        additionalProperties: false,
        properties: { description: { type: "string", minLength: 1 } },
      },
      Repository: {
        type: "object",
        required: ["name", "description", "updated_at"],
        properties: {
          name: { type: "string" },
          description: { type: "string" },
          updated_at: { type: "string", format: "date-time" },
        },
      },
    },
  },
  paths: {
    ...generated.paths,
    "/api/v1/repos/jonas/{name}": {
      parameters: [{ in: "path", name: "name", required: true, schema: { type: "string", minLength: 1 } }],
      get: { operationId: "ReadRepo", responses: { 200: response(repoView), default: errorResponse } },
      patch: {
        operationId: "EditRepo",
        security: [{ session: [] }],
        "x-braid-body-cap": 80,
        parameters: [{ in: "header", name: "If-Match", required: true, schema: { type: "string", pattern: '^"\\d+"$' } }],
        requestBody: {
          required: true,
          content: json({ $ref: "#/components/schemas/Input.RepositoryEdit" }),
        },
        responses: { 200: response(repoView), default: errorResponse },
      },
    },
    [`${repos}/recent`]: {
      get: {
        operationId: "RecentRepos",
        parameters: [{ in: "query", name: "limit", required: true, schema: { type: "integer", minimum: 1, maximum: 2 } }],
        responses: { 200: response({ type: "array", items: repoView }), default: errorResponse },
      },
    },
    [events]: {
      get: {
        operationId: "OpenEvents",
        parameters: [{ in: "header", name: "Last-Event-ID", schema: { type: "integer", minimum: 0 } }],
        responses: {
          200: {
            description: "Event stream.",
            content: { "text/event-stream": { schema: { type: "string", pattern: "^($|id: [0-9]+\\ndata: )" } } },
            headers: requestId,
          },
          default: errorResponse,
        },
      },
    },
  },
};

function handlers() {
  const rows = new Map(canvas.repositories.map((row) => [row.name, { ...row }]));
  return {
    ...createOperations(),
    ReadRepo: ({ path }) => ({ status: 200, body: rows.get(path.name) }),
    EditRepo: ({ path, body }) => {
      const row = { ...rows.get(path.name), ...body };
      return { status: 200, body: row, commit: () => rows.set(path.name, row) };
    },
    RecentRepos: ({ query }) => ({ status: 200, body: [...rows.values()].slice(0, query.limit) }),
    OpenEvents: ({ header }) => ({
      status: 200,
      events: canvasEvents.filter(({ id }) => id > (header["last-event-id"] ?? 0)),
    }),
  };
}

async function listen(spec, fixtures, report = vi.fn()) {
  const middleware = fixtureMiddleware(spec, fixtures, report);
  const server = createServer((req, res) => middleware(req, res, () => res.end("app")));
  onTestFinished(() => {
    server.close();
    server.closeAllConnections();
  });
  server.listen(0, "127.0.0.1");
  await once(server, "listening");
  const bound = server.address();
  if (!bound || typeof bound === "string") throw new Error("Expected a TCP listener");
  return (path: string, init?: RequestInit) => fetch(`http://127.0.0.1:${bound.port}${path}`, init);
}

function edit(body: unknown, headers = { "Content-Type": "application/json", "If-Match": '"1"' }) {
  return { method: "PATCH", headers, body: typeof body === "string" ? body : JSON.stringify(body) };
}

test("the generated API is covered without falling through to the app", async () => {
  const fetchFixture = await listen(generated, createOperations());
  const audit = await fetchFixture("/api/v1/admin/audit?result=locked_out&limit=1");
  expect(audit.status).toBe(200);
  expect(await audit.json()).toEqual({ items: [], next_cursor: null });
  const health = await fetchFixture("/healthz");
  expect(health.status).toBe(200);
  expect(health.headers.get("x-request-id")).toMatch(/^[0-9a-f-]{36}$/);
  expect(await health.json()).toEqual({ ok: true });
  const ready = await fetchFixture("/readyz");
  expect(ready.status).toBe(200);
  expect(await ready.json()).toEqual({ ok: true });
  expect((await fetchFixture("/api/v1/unknown")).status).toBe(404);
  expect((await fetchFixture("/healthz", { method: "POST" })).status).toBe(405);
  expect(await (await fetchFixture("/login")).text()).toBe("app");
});

test("the generated event fixture emits a named greeting and accepts typed topics", async () => {
  const fetchFixture = await listen(generated, createOperations());
  const stream = await fetchFixture(events, { headers: { "Last-Event-ID": "0" } });
  expect(stream.status).toBe(200);
  const id = stream.headers.get("x-request-id");
  const reader = stream.body!.getReader();
  try {
    const greeting = await reader.read();
    expect(new TextDecoder().decode(greeting.value)).toBe(`id: 0\nevent: stream\ndata: {"stream_id":"${id}"}\n\n`);
    const csrf = (await fetchFixture("/api/v1/auth/csrf")).headers.get("x-csrf-token");
    expect(csrf).toMatch(/^[a-f0-9]{64}$/);
    const result = await fetchFixture(`${events}/${id}/topics`, {
      method: "POST",
      headers: { "Content-Type": "application/json", "X-CSRF-Token": csrf! },
      body: JSON.stringify({ topics: ["account"] }),
    });
    expect(result.status).toBe(200);
    expect(await result.json()).toEqual({ topics: ["account"] });
  } finally {
    await reader.cancel();
  }

  const malformed = await listen(generated, {
    ...createOperations(),
    OpenEvents: () => ({ status: 200, events: [{ atMs: 0, id: 0, name: "stream", data: { stream_id: "not-a-uuid" } }] }),
  });
  expect((await malformed(events)).status).toBe(500);
});

test("the generated session client can page, reload CSRF, revoke, and sign out", async () => {
  const fetchFixture = await listen(generated, createOperations());
  const client = createApiClient({
    baseUrl: "http://fixture.invalid",
    fetch(request) {
      const { pathname, search } = new URL(request.url);
      return fetchFixture(`${pathname}${search}`, { method: request.method, headers: request.headers });
    },
  });
  const first = await client.GET("/api/v1/account/sessions", { params: { query: { limit: 1 } } });
  expect(first.response.headers.get("cache-control")).toBe("no-store");
  expect(first.data?.items[0]?.current).toBe(true);
  const cursor = first.data?.next_cursor;
  expect(cursor).toBe(first.data?.items[0]?.id);
  const second = await client.GET("/api/v1/account/sessions", {
    params: { query: { cursor: cursor ?? undefined } },
  });
  expect(second.data?.items[0]).toMatchObject({ current: false, client: null });
  expect(second.data?.next_cursor).toBeNull();

  const refresh = await client.GET("/api/v1/auth/csrf");
  expect(refresh.response.headers.get("cache-control")).toBe("no-store");
  expect(refresh.data).toEqual({
    session_id: cursor,
    user_id: "019b30c4-0900-7000-8000-0000000000a1",
  });
  expect(refresh.data?.user_id).not.toBe(refresh.data?.session_id);
  expect(refresh.data?.user_id).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i);
  expect(refresh.response.headers.get("set-cookie")).toBeNull();
  const csrf = refresh.response.headers.get("x-csrf-token") ?? "";
  expect(csrf).toMatch(/^[a-f0-9]{64}$/);
  const write = { params: { header: { "X-CSRF-Token": csrf } } };
  const forged = await client.POST("/api/v1/account/sessions/revoke-others", {
    params: { header: { "X-CSRF-Token": "b".repeat(64) } },
  });
  expect(forged.error?.code).toBe("forbidden");
  const revoked = await client.POST("/api/v1/account/sessions/revoke-others", write);
  expect(revoked.data?.revoked).toBe(1);
  const gone = await client.DELETE("/api/v1/account/sessions/{id}", {
    params: { ...write.params, path: { id: second.data!.items[0]!.id } },
  });
  expect(gone.error?.code).toBe("not_found");
  const signOut = await client.POST("/api/v1/auth/sign-out", write);
  expect(signOut.response.headers.get("set-cookie")).toContain("Max-Age=0");
  const after = await client.GET("/api/v1/account/sessions");
  expect(after.response.status).toBe(401);
  expect(after.error?.code).toBe("unauthenticated");
});

test("generated setup fixtures require the token and issue session headers only on claim", async () => {
  const fetchFixture = await listen(generated, createOperations({ setupOpen: true }));
  const post = (route: string, body: object) => fetchFixture(`/api/v1/setup/${route}`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify(body),
  });
  const wrong = await post("validate", { token: "wrong" });
  expect(wrong.status).toBe(403);
  const valid = await post("validate", { token: fixtureSetupToken });
  expect(valid.status).toBe(200);
  expect(valid.headers.has("set-cookie")).toBe(false);
  const malformed = await post("claim", { token: fixtureSetupToken, username: ["admin"], password: "fixture password" });
  expect(malformed.status).toBe(400);
  expect(malformed.headers.has("set-cookie")).toBe(false);
  const claimed = await post("claim", { token: fixtureSetupToken, username: "admin", password: "fixture password" });
  expect(claimed.status).toBe(200);
  expect(await claimed.json()).toEqual({ ok: true });
  expect(claimed.headers.get("set-cookie")).toContain("HttpOnly");
  expect(claimed.headers.get("x-csrf-token")).toHaveLength(64);
  expect((await post("validate", { token: fixtureSetupToken })).status).toBe(404);
});

test("a missing, stale, or unsupported fixture contract fails at startup", () => {
  const { EditRepo, ...missing } = handlers();
  expect(() => fixtureMiddleware(document, missing)).toThrow(/PATCH .*EditRepo/);
  expect(() => fixtureMiddleware(generated, { ...createOperations(), Removed() {} })).toThrow(/Removed/);
  const changed = structuredClone(document);
  changed.paths[events].get.responses[200].content["application/xml"] = { schema: { type: "string" } };
  expect(() => fixtureMiddleware(changed, handlers())).toThrow(/Events.*application\/xml/);
});

test("the generated password client keeps its continuation and session in cookies", async () => {
  const fetchFixture = await listen(generated, createOperations());
  const client = createApiClient({
    baseUrl: "http://fixture.invalid",
    async fetch(request) {
      const { pathname, search } = new URL(request.url);
      return fetchFixture(`${pathname}${search}`, {
        method: request.method,
        headers: request.headers,
        body: await request.text(),
      });
    },
  });
  const denied = await client.POST("/api/v1/auth/sign-in/password", {
    body: { login: "admin", password: "bad" },
  });
  expect(denied.data).toEqual({ status: "invalid_credentials", remaining: 4 });
  expect(denied.response.headers.get("set-cookie")).toBeNull();
  const pending = await client.POST("/api/v1/auth/sign-in/password", {
    body: { login: "mfa", password: "fixture-password" },
  });
  expect(pending.data).toEqual({ status: "second_factor_required" });
  expect(pending.response.headers.get("set-cookie")).toContain("__Host-braid_pending_password=fixture");
  expect(pending.response.headers.get("x-csrf-token")).toBeNull();
  const finish = { body: { method: "totp", code: "012345" } } as const;
  const signedIn = await client.POST("/api/v1/auth/sign-in/password/complete", finish);
  expect(signedIn.data).toEqual({ status: "signed_in" });
  expect(signedIn.response.headers.getSetCookie()).toHaveLength(2);
  expect(signedIn.response.headers.get("x-csrf-token")).toMatch(/^[a-f0-9]{64}$/);
  const replay = await client.POST("/api/v1/auth/sign-in/password/complete", finish);
  expect(replay.response.status).toBe(401);
});

test("instance address saves use the generated client, CSRF proof and version", async () => {
  const fetchFixture = await listen(generated, createOperations());
  const client = createApiClient({
    baseUrl: "http://fixture.invalid",
    async fetch(request) {
      const { pathname } = new URL(request.url);
      return fetchFixture(pathname, {
        method: request.method, headers: request.headers, body: request.body ? await request.text() : undefined,
      });
    },
  });
  const path = "/api/v1/admin/settings";
  const before = await client.GET(path);
  expect(before.data).toEqual({
    version: "0", addresses: null, reachability: "not_configured", runners: "waiting", agents: "waiting",
  });
  const proof = await client.GET("/api/v1/auth/csrf");
  const csrf = proof.response.headers.get("x-csrf-token")!;
  const body = { public_url: "https://forge.example", ssh_host: "ssh.example", ssh_port: 2222 };
  const save = (token: string, version: string) => client.PUT(path, {
    params: { header: { "If-Match": `"${version}"`, "X-CSRF-Token": token } },
    body,
  });
  expect((await save("b".repeat(64), "0")).error?.code).toBe("forbidden");
  const saved = await save(csrf, before.data!.version);
  expect(saved.data).toEqual({
    version: "1", addresses: { ...body, content_origin: null },
    reachability: "not_checked", runners: "waiting", agents: "waiting",
  });
  expect((await save(csrf, "0")).error?.code).toBe("conflict");
  expect((await client.GET(path)).data).toEqual(saved.data);
});

test("the generated enrollment contract requires CSRF and returns recovery codes only once", async () => {
  const fetchFixture = await listen(generated, createOperations());
  const client = createApiClient({
    baseUrl: "http://fixture.invalid",
    async fetch(request) {
      const { pathname, search } = new URL(request.url);
      return fetchFixture(`${pathname}${search}`, {
        method: request.method,
        headers: request.headers,
        body: request.body ? await request.text() : undefined,
      });
    },
  });
  const csrf = await client.GET("/api/v1/auth/csrf");
  const params = { header: { "X-CSRF-Token": csrf.response.headers.get("x-csrf-token") ?? "" } };
  const denied = await client.POST("/api/v1/account/totp/start", {
    params: { header: { "X-CSRF-Token": "b".repeat(64) } },
  });
  expect(denied.response.status).toBe(403);
  const draft = await client.POST("/api/v1/account/totp/start", { params });
  expect(draft.response.headers.get("cache-control")).toBe("no-store");
  expect(draft.data?.manual_key).toMatch(/^[A-Z2-7]{32}$/);
  expect(draft.data?.qr_image_url).toMatch(/^data:image\/svg\+xml,/);
  const finish = { params, body: { draft_id: draft.data!.draft_id, code: "012345" } };
  const enrolled = await client.POST("/api/v1/account/totp/confirm", finish);
  expect(enrolled.response.headers.get("cache-control")).toBe("no-store");
  expect(enrolled.response.headers.get("set-cookie")).toBeNull();
  expect(new Set(enrolled.data?.recovery_codes).size).toBe(10);
  const replay = await client.POST("/api/v1/account/totp/confirm", finish);
  expect(replay.response.status).toBe(409);
  expect(replay.data).toBeUndefined();
});

test("static paths beat templates and decoded query values must satisfy the schema", async () => {
  const fetchFixture = await listen(document, handlers());
  const recent = await fetchFixture(`${repos}/recent?limit=1`);
  expect(await recent.json()).toEqual([expect.objectContaining({ name: "braid" })]);
  expect(await (await fetchFixture(`${repos}/br%61id`)).json()).toMatchObject({ name: "braid" });
  for (const query of ["", "?limit=3", "?limit=1.5", "?limit=1&limit=2", "?limit=1&unknown=true"]) {
    const invalid = await fetchFixture(`${repos}/recent${query}`);
    expect(invalid.status).toBe(400);
    expect(await invalid.json()).toMatchObject({
      code: "invalid_request",
      request_id: invalid.headers.get("x-request-id"),
    });
  }
});

test("bad input never changes the memory seed; a valid write is visible only in its own process state", async () => {
  const fetchFixture = await listen(document, handlers());
  const initial = await (await fetchFixture(repo)).json();
  const invalid = [
    edit("{broken"),
    edit({ description: false }),
    edit({ description: "valid", typo: true }),
    edit({ description: "valid" }, { "Content-Type": "text/plain", "If-Match": '"1"' }),
    edit({ description: "valid" }, { "Content-Type": "application/json", "If-Match": "1" }),
    edit(undefined),
  ];
  for (const request of invalid) expect((await fetchFixture(repo, request)).status).toBe(400);
  expect((await fetchFixture(repo, edit({ description: "a".repeat(80) }))).status).toBe(413);
  expect(await (await fetchFixture(repo)).json()).toEqual(initial);

  const edited = await fetchFixture(repo, edit({ description: "A fixture change" }));
  expect(edited.status).toBe(200); // The security declaration does not create a fake authz layer.
  expect(await (await fetchFixture(repo)).json()).toEqual({ ...initial, description: "A fixture change" });
  const freshFixture = await listen(document, handlers());
  expect(await (await freshFixture(repo)).json()).toEqual(initial);
});

test("response schema, headers and success-status drift are loud and cannot commit writes", async () => {
  const commit = vi.fn();
  const changed = structuredClone(document);
  const report = vi.fn();
  changed.paths["/api/v1/repos/jonas/{name}"].patch.responses[200].headers["X-Revision"] = {
    required: true,
    schema: { type: "string", pattern: '^"\\d+"$' },
  };
  const outputs = [
    [{ status: 201, body: canvas.repositories[0] }, /201/],
    [{ status: 200, body: canvas.repositories[0] }, /x-revision/i],
    [{ status: 200, body: { ...canvas.repositories[0], updated_at: "yesterday" }, headers: { "X-Revision": '"1"' } }, /date-time/],
  ] as const;
  for (const [reply, diagnostic] of outputs) {
    const fetchFixture = await listen(changed, { ...handlers(), EditRepo: () => ({ ...reply, commit }) }, report);
    const failure = await fetchFixture(repo, edit({ description: "ignored" }));
    expect(failure.status).toBe(500);
    expect(await failure.text()).toMatch(diagnostic);
    expect(report.mock.lastCall?.[0]).toMatch(/EditRepo/);
  }
  expect(commit).not.toHaveBeenCalled();
});

test("scripted SSE sends ordered frames and resumes from Last-Event-ID", async () => {
  const fetchFixture = await listen(document, handlers());
  const started = performance.now();
  const stream = await fetchFixture(events, {
    headers: { "Last-Event-ID": "1" },
    signal: AbortSignal.timeout(4000),
  });
  expect(stream.status).toBe(200);
  expect(stream.headers.get("content-type")).toBe("text/event-stream");
  const reader = stream.body!.getReader();
  try {
    const decoder = new TextDecoder();
    let received = "";
    while (received.split("\n\n").length < 3) {
      const { value, done } = await reader.read();
      if (done) break;
      received += decoder.decode(value, { stream: true });
    }
    expect(received).toBe(
      'id: 2\ndata: {"resource_key":"jonas/braid/pulls/1284","kind":"pull.updated","sequence":2}\n\n' +
      'id: 3\ndata: {"resource_key":"jonas/braid/queue","kind":"queue.updated","sequence":3}\n\n',
    );
    expect(performance.now() - started).toBeGreaterThanOrEqual(350);
  } finally {
    await reader.cancel();
  }
});

test("a stream that violates the response schema fails before sending SSE headers", async () => {
  const changed = structuredClone(document);
  changed.paths[events].get.responses[200].content["text/event-stream"].schema.pattern = "^event: refetch";
  const report = vi.fn();
  const fetchFixture = await listen(changed, handlers(), report);
  const failure = await fetchFixture(events);
  expect(failure.status).toBe(500);
  expect(await failure.text()).toMatch(/Invalid SSE response/);
  expect(report.mock.lastCall?.[0]).toMatch(/Events/);
});
