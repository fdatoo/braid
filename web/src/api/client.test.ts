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
  expectTypeOf<Parameters<typeof client.GET>[0]>().toEqualTypeOf<"/healthz">();
  expect(result.data).toEqual({ ok: true });
  expect(requestId(result)).toBe(id);
});

test("an error exposes the wire code and request ID", async () => {
  const body = {
    code: "rate_limited",
    message: "Too many requests.",
    request_id: id,
  } satisfies ApiError;

  const client = createApiClient({
    baseUrl: "https://braid.example",
    async fetch() {
      return Response.json(body, { status: 429, headers: { "X-Request-Id": id } });
    },
  });
  const result = await client.GET("/healthz");

  expectTypeOf(result.error).toEqualTypeOf<ApiError | undefined>();
  expectTypeOf<string>().not.toExtend<ApiError["code"]>();
  expect(result.error?.code).toBe("rate_limited");
  expect(result.response.status).toBe(429);
  expect(requestId(result)).toBe(id);
  expect(requestId({ response: new Response(), error: body })).toBe(id);
  expect(requestId({ response: new Response() })).toBeUndefined();
});
