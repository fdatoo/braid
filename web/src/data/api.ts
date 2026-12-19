import { createApiClient, requestId, type ApiError } from "../api/client";

export type ApiClient = ReturnType<typeof createApiClient>;

export class ApiFailure extends Error {
  readonly status: number;
  readonly requestId: string | undefined;
  readonly code: ApiError["code"] | undefined;

  constructor(result: { response: Response; error?: ApiError }) {
    super(result.error?.message || `Request failed (${result.response.status}).`);
    this.name = "ApiFailure";
    this.status = result.response.status;
    this.requestId = requestId(result);
    this.code = result.error?.code;
  }
}

/** Use at the generated-client boundary, including for writes that return no body. */
export function apiData<Result extends { response: Response; error?: ApiError; data?: unknown }>(
  result: Result,
): Extract<Result, { data: unknown }>["data"] {
  if (!result.response.ok) throw new ApiFailure(result);
  return result.data as Extract<Result, { data: unknown }>["data"];
}
