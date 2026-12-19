import { flush } from "solid-js";
import { expect, test, vi } from "vitest";
import { createSession, SessionEndedError } from "./session";

const unauthorized = () => new Response("expired", { status: 401 });
const request = () => new Request("https://braid.example/healthz");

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
  const result = session.fetch(new Request("https://braid.example/write", {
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
