import { flush } from "solid-js";
import { expect, test, vi } from "vitest";
import { createDataLayer } from "./index";
import { createSession, CsrfUnavailableError, SessionEndedError } from "./session";

const unauthorized = () => new Response("expired", { status: 401 });
const foreignOrigin = () => location.origin === "https://evil.example" ? "https://other.example" : "https://evil.example";
const request = () => new Request(`${location.origin}/healthz`);

test("concurrent 401s wait for the same sign-in, and a second 401 does not replay again", async () => {
  const fetch = vi.fn(async () => unauthorized());
  const session = createSession("alice", fetch);
  const first = session.fetch(request());
  const second = session.fetch(request());
  await vi.waitFor(() => {
    flush();
    expect(session.expired()).toBe(true);
  });
  const third = session.fetch(request());
  expect(fetch).toHaveBeenCalledTimes(2);

  expect(session.resume("alice")).toBe(true);
  expect((await Promise.all([first, second, third])).map((result) => result.status))
    .toEqual([401, 401, 401]);
  flush();
  expect(session.expired()).toBe(true);
  expect(fetch).toHaveBeenCalledTimes(5);
});

test("replay sends the captured write body and the original idempotency key", async () => {
  const attempts: Array<{ body: string; key: string | null; version: string | null }> = [];
  const session = createSession("alice", async (request) => {
    attempts.push({
      body: await request.text(),
      key: request.headers.get("Idempotency-Key"),
      version: request.headers.get("If-Match"),
    });
    return attempts.length === 1 ? unauthorized() : new Response(null, { status: 204 });
  });
  const result = session.fetch(new Request(`${location.origin}/write`, {
    method: "PATCH",
    body: '{"description":"first edit"}',
    headers: { "Idempotency-Key": "original", "If-Match": '"7"' },
  }));
  await vi.waitFor(() => {
    flush();
    expect(session.expired()).toBe(true);
  });
  session.resume("alice");
  expect((await result).status).toBe(204);
  expect(attempts).toEqual(Array(2).fill({
    body: '{"description":"first edit"}', key: "original", version: '"7"',
  }));
});

test("an old in-flight 401 does not expire freshly confirmed credentials", async () => {
  let answerLate!: (response: Response) => void;
  const late = new Promise<Response>((resolve) => { answerLate = resolve; });
  const fetch = vi.fn(async () => new Response("fresh"))
    .mockImplementationOnce(async () => late)
    .mockImplementationOnce(async () => unauthorized());
  const session = createSession("alice", fetch);
  const first = session.fetch(request());
  const second = session.fetch(request());
  await vi.waitFor(() => {
    flush();
    expect(session.expired()).toBe(true);
  });
  session.resume("alice");
  answerLate(unauthorized());
  expect(await (await first).text()).toBe("fresh");
  expect(await (await second).text()).toBe("fresh");
  flush();
  expect(session.expired()).toBe(false);
  expect(fetch).toHaveBeenCalledTimes(4);
});

test("a different sign-in revokes the old scope without replaying work", async () => {
  const fetch = vi.fn(async () => unauthorized());
  const session = createSession("alice", fetch);
  const waiting = expect(session.fetch(request())).rejects.toBeInstanceOf(SessionEndedError);
  await vi.waitFor(() => {
    flush();
    expect(session.expired()).toBe(true);
  });
  expect(session.resume("bob")).toBe(false);
  await waiting;
  await expect(session.fetch(request())).rejects.toBeInstanceOf(SessionEndedError);
  expect(fetch).toHaveBeenCalledOnce();
});

test("an initial unsafe send injects the live CSRF token and preserves the write preconditions", async () => {
  const attempts: Array<{ body: string; key: string | null; version: string | null; csrf: string | null; redirect: RequestRedirect }> = [];
  const session = createSession("alice", async (request) => {
    attempts.push({
      body: await request.text(),
      key: request.headers.get("Idempotency-Key"),
      version: request.headers.get("If-Match"),
      csrf: request.headers.get("X-CSRF-Token"),
      redirect: request.redirect,
    });
    return new Response(null, { status: 204 });
  }, { csrfToken: () => "live-token", baseUrl: location.origin });
  const result = await session.fetch(new Request(`${location.origin}/write`, {
    method: "POST",
    body: '{"description":"initial edit"}',
    headers: { "Idempotency-Key": "initial-key", "If-Match": '"3"', "X-CSRF-Token": "stale" },
  }));
  expect(result.status).toBe(204);
  expect(attempts).toEqual([
    { body: '{"description":"initial edit"}', key: "initial-key", version: '"3"', csrf: "live-token", redirect: "manual" },
  ]);
});

test("replay reads a rotated CSRF token at send time and preserves the write preconditions", async () => {
  let current = "first-token";
  const attempts: Array<{ body: string; key: string | null; version: string | null; csrf: string | null; redirect: RequestRedirect }> = [];
  const session = createSession("alice", async (request) => {
    attempts.push({
      body: await request.text(),
      key: request.headers.get("Idempotency-Key"),
      version: request.headers.get("If-Match"),
      csrf: request.headers.get("X-CSRF-Token"),
      redirect: request.redirect,
    });
    return attempts.length === 1 ? unauthorized() : new Response(null, { status: 204 });
  }, { csrfToken: () => current, baseUrl: location.origin });
  const result = session.fetch(new Request(`${location.origin}/write`, {
    method: "PATCH",
    body: '{"description":"first edit"}',
    headers: { "Idempotency-Key": "original", "If-Match": '"7"', "X-CSRF-Token": "stale" },
  }));
  await vi.waitFor(() => {
    flush();
    expect(session.expired()).toBe(true);
  });
  current = "rotated-token";
  session.resume("alice");
  expect((await result).status).toBe(204);
  expect(attempts).toEqual([
    { body: '{"description":"first edit"}', key: "original", version: '"7"', csrf: "first-token", redirect: "manual" },
    { body: '{"description":"first edit"}', key: "original", version: '"7"', csrf: "rotated-token", redirect: "manual" },
  ]);
});

test("a write waiting for sign-in uses the token live at its send, not at capture", async () => {
  let current = "before-sign-in";
  const attempts: Array<{ csrf: string | null; body: string }> = [];
  const session = createSession("alice", async (request) => {
    attempts.push({ csrf: request.headers.get("X-CSRF-Token"), body: await request.text() });
    return new Response(null, { status: 204 });
  }, { csrfToken: () => current, baseUrl: location.origin });
  session.expire();
  const write = session.fetch(new Request(`${location.origin}/write`, {
    method: "POST", body: '{"description":"queued"}',
  }));
  expect(attempts).toEqual([]);
  current = "after-sign-in";
  session.resume("alice");
  expect((await write).status).toBe(204);
  expect(attempts).toEqual([{ csrf: "after-sign-in", body: '{"description":"queued"}' }]);
});

test("an account change does not replay a waiting write with a new CSRF token", async () => {
  const fetch = vi.fn(async () => unauthorized());
  let tokenCalls = 0;
  const session = createSession("alice", fetch, {
    csrfToken: () => { tokenCalls++; return "alice-token"; },
    baseUrl: location.origin,
  });
  const waiting = expect(session.fetch(new Request(`${location.origin}/write`, {
    method: "POST", body: "{}",
  }))).rejects.toBeInstanceOf(SessionEndedError);
  await vi.waitFor(() => {
    flush();
    expect(session.expired()).toBe(true);
  });
  expect(fetch).toHaveBeenCalledOnce();
  expect(tokenCalls).toBe(1);
  expect(session.resume("bob")).toBe(false);
  await waiting;
  await expect(session.fetch(new Request(`${location.origin}/write`, {
    method: "POST", body: "{}",
  }))).rejects.toBeInstanceOf(SessionEndedError);
  expect(fetch).toHaveBeenCalledOnce();
  expect(tokenCalls).toBe(1);
});

test("a missing CSRF token fails closed on unsafe sends but does not block GETs", async () => {
  let tokenCalls = 0;
  const fetch = vi.fn(async () => new Response("ok"));
  const session = createSession("alice", fetch, {
    csrfToken: () => { tokenCalls++; return undefined; },
    baseUrl: location.origin,
  });
  await expect(session.fetch(new Request(`${location.origin}/write`, {
    method: "POST", body: "{}",
  }))).rejects.toBeInstanceOf(CsrfUnavailableError);
  expect(fetch).not.toHaveBeenCalled();
  expect(tokenCalls).toBe(1);
  expect((await session.fetch(request())).status).toBe(200);
  expect(fetch).toHaveBeenCalledOnce();
  expect(tokenCalls).toBe(1);
});

test("a CSRF send to a different origin fails closed", async () => {
  const fetch = vi.fn(async () => new Response("ok"));
  const session = createSession("alice", fetch, {
    csrfToken: () => "token",
    baseUrl: location.origin,
  });
  await expect(session.fetch(new Request(`${foreignOrigin()}/write`, {
    method: "POST", body: "{}",
  }))).rejects.toBeInstanceOf(CsrfUnavailableError);
  expect(fetch).not.toHaveBeenCalled();
});

test("a configured baseUrl that differs from location.origin fails closed", async () => {
  let tokenCalls = 0;
  const fetch = vi.fn(async () => new Response("ok"));
  const session = createSession("alice", fetch, {
    csrfToken: () => { tokenCalls++; return "token"; },
    baseUrl: foreignOrigin(),
  });
  for (const origin of [location.origin, foreignOrigin()]) {
    await expect(session.fetch(new Request(`${origin}/write`, {
      method: "POST", body: "{}",
    }))).rejects.toBeInstanceOf(CsrfUnavailableError);
  }
  expect(fetch).not.toHaveBeenCalled();
  expect(tokenCalls).toBe(0);
});

test("an unsafe send without a CSRF provider fails closed to a foreign origin", async () => {
  for (const options of [undefined, { baseUrl: location.origin }]) {
    const fetch = vi.fn(async () => new Response("ok"));
    const session = createSession("alice", fetch, options);
    await expect(session.fetch(new Request(`${foreignOrigin()}/write`, {
      method: "POST", body: "{}",
    }))).rejects.toBeInstanceOf(CsrfUnavailableError);
    expect(fetch).not.toHaveBeenCalled();
  }
});

test("an unsafe send without a CSRF provider is sent to the browser origin without a proof", async () => {
  const seen: Array<{ csrf: string | null; body: string }> = [];
  const session = createSession("alice", async (request) => {
    seen.push({ csrf: request.headers.get("X-CSRF-Token"), body: await request.text() });
    return new Response(null, { status: 204 });
  });
  const result = await session.fetch(new Request(`${location.origin}/write`, {
    method: "POST", body: '{"description":"unprotected"}',
  }));
  expect(result.status).toBe(204);
  expect(seen).toEqual([{ csrf: null, body: '{"description":"unprotected"}' }]);
});

test("a stubbed browser origin authorizes a matching baseUrl and rejects the unstubbed origin", async () => {
  vi.stubGlobal("location", { origin: "https://braid.example" });
  try {
    const seen: Array<string | null> = [];
    const session = createSession("alice", async (request) => {
      seen.push(request.headers.get("X-CSRF-Token"));
      return new Response(null, { status: 204 });
    }, { csrfToken: () => "stub-token", baseUrl: "https://braid.example" });
    expect((await session.fetch(new Request("https://braid.example/write", {
      method: "POST", body: "{}",
    }))).status).toBe(204);
    expect(seen).toEqual(["stub-token"]);
    await expect(session.fetch(new Request("http://localhost:3000/write", {
      method: "POST", body: "{}",
    }))).rejects.toBeInstanceOf(CsrfUnavailableError);
    expect(seen).toEqual(["stub-token"]);
  } finally {
    vi.unstubAllGlobals();
  }
});

test.each([307, 308])("a tokenless write never follows a %i to another origin", async status => {
  const session = createSession("alice", async request => {
    expect(request.redirect).toBe("manual");
    expect(await request.text()).toBe("private edit");
    return Response.redirect(`${foreignOrigin()}/write`, status);
  });
  const response = await session.fetch(new Request(`${location.origin}/write`, {
    method: "POST", body: "private edit",
  }));
  expect(response.status).toBe(status);
});

test("a captured token fails closed without a provider even on the browser origin", async () => {
  const fetch = vi.fn(async () => unauthorized());
  const session = createSession("alice", fetch);
  await expect(session.fetch(new Request(`${location.origin}/write`, {
    method: "POST", headers: { "X-CSRF-Token": "captured" },
  }))).rejects.toBeInstanceOf(CsrfUnavailableError);
  expect(fetch).not.toHaveBeenCalled();
  expect(session.expired()).toBe(false);
});

test.each([location.origin, foreignOrigin()])(
  "a captured token alone cannot authorize a write to %s or its replay", async origin => {
    const fetch = vi.fn(async () => unauthorized());
    const session = createSession("alice", fetch, { baseUrl: location.origin });
    await expect(session.fetch(new Request(`${origin}/write`, {
      method: "POST", headers: { "X-CSRF-Token": "captured" },
    }))).rejects.toBeInstanceOf(CsrfUnavailableError);
    expect(fetch).not.toHaveBeenCalled();
    expect(session.expired()).toBe(false);
  },
);

test("safe requests strip supplied proof before a cross-origin send or redirect", async () => {
  const session = createSession("alice", async request => {
    expect(request.headers.has("X-CSRF-Token")).toBe(false);
    return Response.redirect(`${foreignOrigin()}/redirect`);
  });
  for (const origin of [location.origin, foreignOrigin()]) {
    const response = await session.fetch(new Request(origin, { headers: { "X-CSRF-Token": "stale" } }));
    expect(response.status).toBe(302);
  }
});

test("CSRF is not injected on GETs", async () => {
  let tokenCalls = 0;
  const seen: Array<{ csrf: string | null; redirect: RequestRedirect }> = [];
  const session = createSession("alice", async (request) => {
    seen.push({ csrf: request.headers.get("X-CSRF-Token"), redirect: request.redirect });
    return Response.json({ ok: true });
  }, {
    csrfToken: () => { tokenCalls++; return "token"; },
    baseUrl: location.origin,
  });
  expect((await session.fetch(request())).status).toBe(200);
  expect(seen).toEqual([{ csrf: null, redirect: "follow" }]);
  expect(tokenCalls).toBe(0);
});

test("without a configured baseUrl, CSRF sends are checked against location.origin", async () => {
  const seen: Array<string | null> = [];
  const session = createSession("alice", async (request) => {
    seen.push(request.headers.get("X-CSRF-Token"));
    return new Response(null, { status: 204 });
  }, { csrfToken: () => "local-token" });
  const result = await session.fetch(new Request(new URL("/write", location.origin).toString(), {
    method: "POST", body: "{}",
  }));
  expect(result.status).toBe(204);
  expect(seen).toEqual(["local-token"]);
});

test("createDataLayer passes its live CSRF token to unsafe sends", async () => {
  const seen: Array<{ csrf: string | null; body: string; redirect: RequestRedirect }> = [];
  const data = createDataLayer({
    accountId: "alice",
    baseUrl: location.origin,
    csrfToken: () => "live-token",
    fetch: async (request) => {
      seen.push({
        csrf: request.headers.get("X-CSRF-Token"),
        body: await request.text(),
        redirect: request.redirect,
      });
      return Response.json({ topics: ["account"] });
    },
  });
  try {
    const result = await data.api.POST("/api/v1/events/{stream_id}/topics", {
      params: {
        path: { stream_id: "0194504a-0000-7000-8000-000000000001" },
        header: { "X-CSRF-Token": "stale" },
      },
      body: { topics: ["account"] },
    });
    expect(result.data).toEqual({ topics: ["account"] });
    expect(seen).toEqual([{ csrf: "live-token", body: '{"topics":["account"]}', redirect: "manual" }]);
  } finally {
    data.dispose();
  }
});

test("a canceled call leaves the sign-in wait without making a retry", async () => {
  const fetch = vi.fn(async () => unauthorized());
  const session = createSession("alice", fetch);
  const abort = new AbortController();
  const waiting = expect(session.fetch(new Request(request(), { signal: abort.signal })))
    .rejects.toMatchObject({ name: "AbortError" });
  await vi.waitFor(() => {
    flush();
    expect(session.expired()).toBe(true);
  });
  abort.abort();
  await waiting;
  session.resume("alice");
  expect(fetch).toHaveBeenCalledOnce();
});
