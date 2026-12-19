import createClient, { type ClientOptions } from "openapi-fetch";
import type { components, paths } from "./schema";

export type ApiError = components["schemas"]["ApiError"];
export type ErrorCode = ApiError["code"];

/** Request and response types come from the generated paths, including errors. */
export function createApiClient(options?: ClientOptions) {
  return createClient<paths>(options);
}

/** The header is present on success and errors; the error body can also carry the ID. */
export function requestId(result: { response: Response; error?: ApiError }): string | undefined {
  return result.response.headers.get("X-Request-Id") ?? result.error?.request_id;
}
