import { fixtureTotpKey, fixtureTotpQr } from "./totp.mjs";

// AccountSettings, AssigneePicker, Code, NotFound, Commits and PullRequest.
// Dec 18 makes the Dec 14 entries in Commits four days old.
export const canvas = {
  now: "2026-12-18T15:00:00Z",
  people: [
    { handle: "jonas", display_name: "Jonas", email: "jonas@users.braid.local" },
    { handle: "mira", display_name: "mira" },
    { handle: "aiko", display_name: "aiko" },
    { handle: "lea", display_name: "lea" },
  ],
  repositories: [
    {
      owner: "jonas", name: "braid", description: "A Linear-inspired forge for agentic development.",
      default_branch: "main", language: "Rust", updated_at: "2026-12-18T12:00:00Z",
    },
    {
      owner: "jonas", name: "braid-cli", description: "", default_branch: "main", language: "Rust",
      updated_at: "2026-12-14T15:00:00Z",
    },
    {
      owner: "jonas", name: "docs", description: "", default_branch: "main",
      updated_at: "2026-12-11T15:00:00Z",
    },
  ],
};

// Relative to opening a stream. Keep the clock and event IDs fixed for screenshots and reconnects.
export const canvasEvents = [
  { atMs: 100, id: 1, data: { resource_key: "jonas/braid/pulls/1284", kind: "pull.updated", sequence: 1 } },
  { atMs: 250, id: 2, data: { resource_key: "jonas/braid/pulls/1284", kind: "pull.updated", sequence: 2 } },
  { atMs: 400, id: 3, data: { resource_key: "jonas/braid/queue", kind: "queue.updated", sequence: 3 } },
];

export const fixtureSetupToken = `brd_setup_${"a".repeat(64)}`;

// A single scripted browser account, not an authentication implementation.
// Canvas fixtures start signed in; setup tests opt into an unclaimed instance.
export function createOperations({ setupOpen = false } = {}) {
  const created_at = Date.parse(canvas.now) * 1000;
  const expires_at = created_at + 30 * 24 * 60 * 60 * 1_000_000;
  const current = "019b30c4-0900-7000-8000-000000000001";
  const owner = "019b30c4-0900-7000-8000-0000000000a1";
  const other = "019b30c4-0900-7000-8000-000000000002";
  const csrf = "a".repeat(64);
  let awaitingFactor = false;
  let totpEnrolled = false;
  let draft = null;
  let draftSequence = 0;
  const continuation = "__Host-braid_pending_password";
  const cookieFlags = "Path=/; HttpOnly; Secure";
  const signedIn = {
    "Set-Cookie": `__Host-braid_session=fixture; ${cookieFlags}; SameSite=Lax`,
    "X-CSRF-Token": csrf,
  };
  const currentRow = {
    id: current, current: true, created_at, expires_at, last_used_at: created_at,
    client: { device_description: "Safari on macOS", ip_address: "192.0.2.10" },
  };
  const rows = new Map(setupOpen ? [] : [
    [current, currentRow],
    [other, {
      id: other, current: false, created_at, expires_at, last_used_at: null, client: null,
    }],
  ]);
  const noStore = { "Cache-Control": "no-store" };
  const ok = (body, extra, commit) => ({ status: 200, body, headers: { ...noStore, ...extra }, commit });
  const error = (status, code, message, request_id) => ({ status, headers: noStore, body: { code, message, request_id } });
  const privateOperation = (run, write = false) => (input) => {
    const id = input.requestId;
    if (!rows.has(current)) return error(401, "unauthenticated", "Sign in to continue.", id);
    if (write && input.header["x-csrf-token"] !== csrf) {
      return error(403, "forbidden", "You are not allowed to do that.", id);
    }
    return run(input, id);
  };
  const notFound = (id) => error(404, "not_found", "The requested resource was not found.", id);
  const conflict = (id, commit) => ({
    ...error(409, "conflict", "The resource changed. Refresh and try again.", id),
    commit,
  });
  const setup = ({ body, requestId }, claim = false) => {
    if (!setupOpen) return notFound(requestId);
    if (body.token !== fixtureSetupToken) {
      return error(403, "forbidden", "You are not allowed to do that.", requestId);
    }
    return claim ? ok({ ok: true }, signedIn, () => {
      setupOpen = false;
      rows.set(current, currentRow);
    }) : ok({ ok: true });
  };
  let settings = {
    version: "0", addresses: null, reachability: "not_configured", runners: "waiting", agents: "waiting",
  };
  return {
    Health: () => ({ status: 200, body: { ok: true } }),
    Ready: () => ({ status: 200, body: { ok: true } }),
    ValidateSetupToken: (input) => setup(input),
    ClaimSetup: (input) => setup(input, true),
    AdminAudit: privateOperation(() => ok({ items: [], next_cursor: null })),
    ReadInstanceSettings: privateOperation(() => ok(settings)),
    SaveInstanceSettings: privateOperation(({ header, body }, id) => {
      if (header["if-match"] !== `"${settings.version}"`) {
        return error(409, "conflict", "The resource has changed. Refresh and try again.", id);
      }
      const next = {
        ...settings, version: String(BigInt(settings.version) + 1n),
        addresses: { ...body, content_origin: body.content_origin ?? null },
        reachability: "not_checked",
      };
      return ok(next, {}, () => { settings = next; });
    }, true),
    // The stream stays open after the greeting to avoid a reconnect loop.
    OpenEvents: privateOperation(({ header }, id) => {
      if ((header["last-event-id"] ?? "0") !== "0") {
        return error(400, "invalid_request", "The request is invalid.", id);
      }
      return { status: 200, events: [{ atMs: 0, id: 0, name: "stream", data: { stream_id: id } }] };
    }),
    ReplaceEventTopics: privateOperation(({ body }) => ok(body), true),
    // Script the two outcomes without authenticating real credentials.
    SignInPassword: ({ body, requestId }) => {
      if (setupOpen) return notFound(requestId);
      if (body.password !== "fixture-password") return ok({ status: "invalid_credentials", remaining: 4 });
      if (body.login === "admin" && !totpEnrolled) {
        return ok({ status: "signed_in" }, signedIn, () => {
          awaitingFactor = false;
          rows.set(current, currentRow);
        });
      }
      return ok({ status: "second_factor_required" }, {
        "Set-Cookie": `${continuation}=fixture; Max-Age=300; ${cookieFlags}; SameSite=Strict`,
      }, () => { awaitingFactor = true; });
    },
    CompletePasswordSignIn: ({ body, requestId }) => {
      if (!awaitingFactor || body.method !== "totp" || body.code !== "012345") {
        return error(401, "unauthenticated", "Sign in to continue.", requestId);
      }
      return {
        status: 200,
        body: { status: "signed_in" },
        headers: [
          ["Cache-Control", "no-store"],
          ...Object.entries(signedIn),
          ["Set-Cookie", `${continuation}=; Max-Age=0; ${cookieFlags}; SameSite=Strict`],
        ],
        commit: () => {
          awaitingFactor = false;
          rows.set(current, currentRow);
        },
      };
    },
    StartTotpEnrollment: privateOperation(() => {
      const draft_id = (++draftSequence).toString(16).padStart(32, "0");
      return ok({ draft_id, manual_key: fixtureTotpKey, qr_image_url: fixtureTotpQr }, {}, () => { draft = draft_id; });
    }, true),
    ConfirmTotpEnrollment: privateOperation(({ body }, id) => {
      if (body.draft_id !== draft) return conflict(id);
      if (body.code !== "012345" || totpEnrolled) return conflict(id, () => { draft = null; });
      const recovery_codes = Array.from({ length: 10 }, (_, i) => `brd_recovery_${i.toString(16).repeat(64)}`);
      return ok({ recovery_codes }, {}, () => {
        draft = null;
        totpEnrolled = true;
      });
    }, true),
    ListWebSessions: privateOperation(({ query }, id) => {
      if (query.cursor && !/^[0-9a-f]{8}-[0-9a-f]{4}-7[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/i.test(query.cursor)) {
        return error(400, "invalid_request", "The request is invalid.", id);
      }
      const limit = query.limit ?? 50;
      const entries = [...rows.values()].filter((row) => row.id > (query.cursor?.toLowerCase() ?? ""));
      const items = entries.slice(0, limit);
      return ok({ items, next_cursor: entries.length > limit ? items.at(-1).id : null });
    }),
    RevokeWebSession: privateOperation(({ path }, id) => {
      if (!rows.has(path.id)) return error(404, "not_found", "The requested resource does not exist.", id);
      return ok({ revoked: 1 }, {}, () => rows.delete(path.id));
    }, true),
    RevokeOtherWebSessions: privateOperation(() => {
      const ids = [...rows.keys()].filter((id) => id !== current);
      return ok({ revoked: ids.length }, {}, () => ids.forEach((id) => rows.delete(id)));
    }, true),
    SignOut: privateOperation(() => ok({ revoked: 1 }, {
      "Set-Cookie": "__Host-braid_session=; Path=/; Max-Age=0; HttpOnly; SameSite=Lax; Secure",
    }, () => {
      rows.delete(current);
      draft = null;
    }), true),
    ReadSessionCsrf: privateOperation(() => ok({ session_id: current, user_id: owner }, { "X-CSRF-Token": csrf })),
  };
}
