import { expect, expectTypeOf, test } from "vitest";
import { createApiClient, requestId, type ApiError } from "./client";

const id = "0194504a-0000-7000-8000-000000000001";

test("the registered liveness call returns typed data and a request ID", async () => {
  const client = createApiClient({
    baseUrl: "https://braid.example",
    async fetch(request) {
      expect(request.method).toBe("GET");
      expect(request.url).toBe("https://braid.example/healthz");
      return Response.json({ ok: true }, { headers: { "x-request-id": id } });
    },
  });

  const result = await client.GET("/healthz");
  expectTypeOf(result.data).toEqualTypeOf<{ ok: boolean } | undefined>();
  expectTypeOf<Parameters<typeof client.GET>[0]>().toEqualTypeOf<
    "/healthz" | "/readyz" | "/api/v1/events" | "/api/v1/account/sessions" | "/api/v1/auth/csrf"
    | "/api/v1/admin/audit" | "/api/v1/admin/settings"
  >();
  expectTypeOf<"/not-registered">().not.toExtend<Parameters<typeof client.GET>[0]>();
  expect(result.data).toEqual({ ok: true });
  expect(requestId(result)).toBe(id);
});

test("the event topics call uses the connection ID and typed topic list", async () => {
  const client = createApiClient({
    baseUrl: "https://braid.example",
    async fetch(request) {
      expect(request.method).toBe("POST");
      expect(request.url).toBe(`https://braid.example/api/v1/events/${id}/topics`);
      expect(request.headers.get("X-CSRF-Token")).toBe("a".repeat(64));
      expect(await request.json()).toEqual({ topics: ["account"] });
      return Response.json({ topics: ["account"] });
    },
  });
  const result = await client.POST("/api/v1/events/{stream_id}/topics", {
    params: { path: { stream_id: id }, header: { "X-CSRF-Token": "a".repeat(64) } },
    body: { topics: ["account"] },
  });
  expect(result.data?.topics).toEqual(["account"]);
});

test("an error exposes the wire code and request ID", async () => {
  const body = {
    code: "unavailable",
    message: "The service is temporarily unavailable.",
    request_id: id,
  } satisfies ApiError;

  const client = createApiClient({
    baseUrl: "https://braid.example",
    async fetch() {
      return Response.json(body, { status: 503, headers: { "X-Request-Id": id } });
    },
  });
  const result = await client.GET("/readyz");

  expectTypeOf(result.error).toEqualTypeOf<ApiError | undefined>();
  expectTypeOf<string>().not.toExtend<ApiError["code"]>();
  expect(result.error?.code).toBe("unavailable");
  expect(result.response.status).toBe(503);
  expect(requestId(result)).toBe(id);
  expect(requestId({ response: new Response(), error: body })).toBe(id);
  expect(requestId({ response: new Response() })).toBeUndefined();
});
