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

export const operations = {
  Health: () => ({ status: 200, body: { ok: true } }),
  Ready: () => ({ status: 200, body: { ok: true } }),
  // There are no account changes in this seed. The stream stays open
  // after its greeting so the client does not enter a reconnect loop.
  OpenEvents: ({ header, requestId }) => {
    if ((header["last-event-id"] ?? "0") !== "0") {
      return { status: 400, body: { code: "invalid_request", message: "The request is invalid.", request_id: requestId } };
    }
    return { status: 200, events: [{ atMs: 0, id: 0, name: "stream", data: { stream_id: requestId } }] };
  },
  ReplaceEventTopics: ({ body }) => ({ status: 200, body }),
};
