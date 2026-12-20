import { validateHeaderValue } from "node:http";
import { isIP } from "node:net";
import Ajv2020 from "ajv/dist/2020.js";
import addFormats from "ajv-formats";

const methods = new Set(["get", "head", "options", "post", "put", "patch", "delete", "trace"]);
const json = "application/json";
const sse = "text/event-stream";

class InvalidRequest extends Error {
  constructor(message, status = 400) {
    super(message);
    this.status = status;
  }
}

/** Wire the generated OpenAPI 3.1 routes to explicit fixture operations. */
export function fixtureMiddleware(document, fixtures, report = console.error) {
  if (!document.openapi?.startsWith("3.1.") || !document.paths || document.jsonSchemaDialect) {
    throw new Error("Fixtures require the generated OpenAPI 3.1 document");
  }
  const ajv = new Ajv2020({ strictSchema: true, allErrors: true, ownProperties: true });
  addFormats(ajv);
  // Schemars uses this format for an address that can be IPv4 or IPv6.
  ajv.addFormat("ip", (value) => isIP(value) !== 0);
  // Exact integer values are all the fixture's JSON number type can represent.
  ajv.addFormat("uint64", { type: "number", validate: (value) => Number.isSafeInteger(value) && value >= 0 });
  ajv.addFormat("uint8", { type: "number", validate: (value) => Number.isInteger(value) && value >= 0 && value <= 255 });
  // Keep local Schemars references intact, including references between schemas.
  ajv.addKeyword("components");
  const compile = (schema) => {
    if (schema === undefined) throw new Error("Missing schema");
    const check = ajv.compile({ components: { schemas: document.components?.schemas }, allOf: [schema] });
    return (value) => check(value) ? undefined : ajv.errorsText(check.errors);
  };
  const resolve = (object) => {
    const seen = new Set();
    while (object?.$ref) {
      const ref = object.$ref;
      if (!ref.startsWith("#/") || seen.has(ref)) throw new Error(`Unsupported reference ${ref}`);
      seen.add(ref);
      object = document;
      for (const token of decodeURIComponent(ref.slice(2)).split("/")) {
        const key = token.replaceAll("~1", "/").replaceAll("~0", "~");
        object = Object.hasOwn(object ?? {}, key) ? object[key] : undefined;
      }
      if (!object) throw new Error(`Missing reference ${ref}`);
    }
    return object;
  };

  const seen = new Set();
  const shapes = new Set();
  const routes = Object.entries(document.paths).map(([template, item]) => {
    if (!template.startsWith("/") || item.$ref) throw new Error(`Unsupported fixture path ${template}`);
    const segments = template.split("/").slice(1).map((segment) => {
      const param = /^\{([^{}]+)\}$/.exec(segment)?.[1];
      if (!param && /[{}]/.test(segment)) throw new Error(`Unsupported fixture path ${template}`);
      return { segment, param };
    });
    const shape = segments.map(({ segment, param }) => param ? "{}" : segment).join("/");
    if (shapes.has(shape)) throw new Error(`Ambiguous fixture path ${template}`);
    shapes.add(shape);
    const operations = new Map();
    for (const [method, spec] of Object.entries(item)) {
      if (!methods.has(method)) continue;
      const id = spec.operationId;
      const label = `${method.toUpperCase()} ${template} (${id ?? "no operationId"})`;
      if (!id || !Object.hasOwn(fixtures, id) || typeof fixtures[id] !== "function" || seen.has(id)) {
        throw new Error(`Missing or duplicate fixture for ${label}`);
      }
      seen.add(id);
      try {
        operations.set(method.toUpperCase(), {
          label,
          run: fixtures[id],
          ...compileOperation(spec, item.parameters ?? [], segments, compile, resolve),
        });
      } catch (error) {
        throw new Error(`${label}: ${error.message}`, { cause: error });
      }
    }
    return { segments, operations };
  });
  const stale = Object.keys(fixtures).filter((id) => !seen.has(id));
  if (stale.length) throw new Error(`Fixture operations without OpenAPI routes: ${stale.join(", ")}`);
  // A literal segment takes precedence over a parameter at the same position.
  routes.sort((a, b) => {
    for (let i = 0; i < Math.min(a.segments.length, b.segments.length); i++) {
      const order = Number(Boolean(a.segments[i].param)) - Number(Boolean(b.segments[i].param));
      if (order) return order;
    }
    return 0;
  });

  let sequence = 0;
  return async (req, res, next) => {
    const url = new URL(req.url, "http://127.0.0.1");
    const parts = url.pathname.split("/").slice(1);
    const route = routes.find(({ segments }) =>
      segments.length === parts.length && segments.every(({ segment, param }, i) =>
        param ? parts[i] !== "" : parts[i] === segment));
    if (!route && url.pathname !== "/api" && !url.pathname.startsWith("/api/")) return next();

    const operation = route?.operations.get(req.method);
    if (!operation) {
      if (route) res.setHeader("Allow", [...route.operations.keys()].join(", "));
      res.writeHead(route ? 405 : 404, { "Content-Type": "text/plain; charset=utf-8" });
      res.end(`No fixture operation for ${req.method} ${url.pathname}`);
      return;
    }
    const requestId = `019b30c4-0900-7000-8000-${(++sequence).toString(16).padStart(12, "0")}`;
    try {
      let input;
      try {
        input = await readRequest(req, url, route.segments, operation);
      } catch (error) {
        if (!(error instanceof InvalidRequest)) throw error;
        req.resume();
        send(res, operation, requestId, {
          status: error.status,
          body: {
            code: error.status === 413 ? "payload_too_large" : "invalid_request",
            message: error.message,
            request_id: requestId,
          },
        });
        return;
      }
      if (res.destroyed) return;
      // Handlers are synchronous; response validation precedes a fixture write.
      send(res, operation, requestId, operation.run({ ...input, requestId }));
    } catch (error) {
      const message = `Fixture failure: ${operation.label}: ${error.message}`;
      report(message);
      if (res.headersSent) res.destroy();
      else {
        res.writeHead(500, { "Content-Type": "text/plain; charset=utf-8", "X-Request-Id": requestId });
        res.end(message);
      }
    }
  };
}

function compileOperation(spec, common, segments, compile, resolve) {
  const parameters = new Map();
  for (const entry of [...common, ...(spec.parameters ?? [])]) {
    const param = resolve(entry);
    const { schema, required, in: location } = param;
    const name = location === "header" ? param.name.toLowerCase() : param.name;
    const style = location === "query" ? "form" : "simple";
    const type = resolve(schema)?.type;
    if (!["path", "query", "header"].includes(location) ||
        (param.style !== undefined && param.style !== style) ||
        !["string", "integer", "number", "boolean"].includes(type)) {
      throw new Error(`Unsupported parameter ${location} ${name}`);
    }
    parameters.set(`${location}:${name}`, {
      location, name, required, type, check: compile(schema), maxBytes: param["x-braid-max-bytes"],
    });
  }
  const names = segments.flatMap(({ param }) => param ? [param] : []);
  const captures = [...parameters.values()].filter(({ location }) => location === "path");
  if (captures.length !== names.length || captures.some(({ name, required }) => !required || !names.includes(name))) {
    throw new Error("Declared path parameters must match the template");
  }

  const body = resolve(spec.requestBody);
  const types = (content = {}, supported) => new Map(Object.entries(content).map(([type, media]) => {
    if (!supported.includes(type)) throw new Error(`Unsupported media type ${type}`);
    return [type, compile(media.schema)];
  }));
  const requestBody = body && types(body.content, [json]).get(json);
  if (body && !requestBody) throw new Error("Missing request body schema");
  const cap = spec["x-braid-body-cap"] ?? (body ? 1024 * 1024 : 0);
  if (!Number.isSafeInteger(cap) || cap < 0) throw new Error("Invalid request body cap");

  const responses = new Map(Object.entries(spec.responses).map(([status, entry]) => {
    const { content, headers } = resolve(entry);
    return [status, {
      content: types(content, [json, sse]),
      // The generated SSE schema describes the JSON carried by each frame,
      // while a string schema describes the whole wire body.
      eventPayloads: content?.[sse] && resolve(content[sse].schema)?.type !== "string",
      headers: Object.entries(headers ?? {}).map(([name, entry]) => {
        const { required, schema } = resolve(entry);
        return { name, required, check: compile(schema), type: resolve(schema)?.type };
      }),
    }];
  }));
  return { parameters, requestBody, bodyRequired: body?.required, cap, responses };
}

async function readRequest(req, url, segments, operation) {
  const path = Object.create(null);
  const query = Object.create(null);
  const header = Object.create(null);
  const input = { path, query, header, body: undefined };
  const parts = url.pathname.split("/").slice(1);
  const captures = new Map(segments.flatMap(({ param }, i) => param ? [[param, parts[i]]] : []));
  for (const name of url.searchParams.keys()) {
    if (!operation.parameters.has(`query:${name}`)) throw new InvalidRequest(`Undeclared query parameter ${name}`);
  }
  for (const { location, name, type, required, check, maxBytes } of operation.parameters.values()) {
    let values;
    if (location === "query") values = url.searchParams.getAll(name);
    else if (location === "header") values = req.headersDistinct[name] ?? [];
    else {
      try {
        values = [decodeURIComponent(captures.get(name))];
      } catch {
        throw new InvalidRequest(`Malformed path parameter ${name}`);
      }
    }
    if (!values.length && !required) continue;
    if (values.length !== 1) throw new InvalidRequest(`Expected exactly one ${location} parameter ${name}`);
    const raw = values[0];
    const value = scalar(raw, type);
    const problem = check(value);
    if (problem || (maxBytes !== undefined && Buffer.byteLength(raw) > maxBytes)) {
      throw new InvalidRequest(`Invalid ${location} parameter ${name}: ${problem ?? "byte limit exceeded"}`);
    }
    input[location][name] = value;
  }

  const chunks = [];
  let size = 0;
  for await (const chunk of req.iterator({ destroyOnReturn: false })) {
    size += chunk.length;
    if (size > operation.cap) throw new InvalidRequest("Request body exceeds its fixture cap", 413);
    chunks.push(chunk);
  }
  if (size === 0) {
    if (operation.bodyRequired) throw new InvalidRequest("Missing request body");
    return input;
  }
  if (!operation.requestBody || req.headers["content-type"]?.split(";")[0].trim().toLowerCase() !== json) {
    throw new InvalidRequest("Unexpected request body or Content-Type");
  }
  try {
    input.body = JSON.parse(new TextDecoder("utf-8", { fatal: true }).decode(Buffer.concat(chunks)));
  } catch {
    throw new InvalidRequest("Malformed JSON request body");
  }
  const problem = operation.requestBody(input.body);
  if (problem) throw new InvalidRequest(`Invalid request body: ${problem}`);
  return input;
}

function scalar(raw, type) {
  if (type === "boolean" && /^(true|false)$/.test(raw)) return raw === "true";
  if (type === "integer" && /^-?\d+$/.test(raw)) return Number(raw);
  if (type === "number" && /^-?\d+(\.\d+)?([eE][+-]?\d+)?$/.test(raw)) return Number(raw);
  return raw;
}

function send(res, operation, requestId, { status, headers, body, events, commit }) {
  if (!Number.isInteger(status) || status < 200 || status > 599) throw new Error(`Invalid status ${status}`);
  const spec = operation.responses.get(String(status)) ?? operation.responses.get(`${Math.trunc(status / 100)}XX`)
    ?? (status >= 300 ? operation.responses.get("default") : undefined);
  if (!spec) throw new Error(`Undeclared response status ${status}`);

  const outgoing = new Headers(headers);
  outgoing.set("X-Request-Id", requestId);
  if (body !== undefined && events !== undefined) throw new Error("Expected JSON or SSE, not both");
  const media = events !== undefined ? sse : body !== undefined ? json : undefined;
  const check = spec.content.get(media);
  if (media ? !check : spec.content.size > 0) throw new Error(`Unexpected response media type ${media ?? "(empty)"}`);
  if (media && [204, 205, 304].includes(status)) throw new Error(`Status ${status} cannot carry a body`);
  if (media) outgoing.set("Content-Type", media);
  if (media === sse) outgoing.set("Cache-Control", "no-store");
  for (const { name, required, type, check } of spec.headers) {
    const value = outgoing.get(name);
    if (value === null && !required) continue;
    const problem = value === null ? "required" : check(scalar(value, type));
    if (problem) throw new Error(`Invalid response header ${name}: ${problem}`);
  }
  let bytes;
  if (media === json) {
    bytes = JSON.stringify(body);
    const problem = check(JSON.parse(bytes));
    if (problem) throw new Error(`Invalid JSON response: ${problem}`);
  }
  const frames = media === sse ? eventFrames(events) : undefined;
  if (frames) {
    const problem = spec.eventPayloads
      ? frames.map(({ payload }) => check(payload)).find(Boolean)
      : check(frames.map(({ frame }) => frame).join(""));
    if (problem) throw new Error(`Invalid SSE response: ${problem}`);
  }
  for (const [name, value] of outgoing) validateHeaderValue(name, value);
  commit?.();
  for (const [name, value] of outgoing) {
    res.setHeader(name, name === "set-cookie" ? outgoing.getSetCookie() : value);
  }
  res.statusCode = status;
  if (!frames) {
    res.end(bytes);
    return;
  }
  res.flushHeaders();
  const timers = frames.map(({ atMs, frame }) => setTimeout(() => res.write(frame), atMs));
  res.once("close", () => timers.forEach(clearTimeout));
}

function eventFrames(events) {
  let delay = 0;
  let previous = -1;
  return events.map(({ atMs, id, name, data }) => {
    const serialized = JSON.stringify(data);
    if (!Number.isSafeInteger(atMs) || atMs < delay || atMs > 2_147_483_647 ||
        !Number.isSafeInteger(id) || id <= previous || serialized === undefined ||
        (name !== undefined && !/^[a-z][a-z0-9_]*$/.test(name))) {
      throw new Error("Invalid SSE schedule: use ordered delays, increasing IDs and JSON data");
    }
    delay = atMs;
    previous = id;
    const event = name === undefined ? "" : `event: ${name}\n`;
    return { atMs, frame: `id: ${id}\n${event}data: ${serialized}\n\n`, payload: JSON.parse(serialized) };
  });
}
