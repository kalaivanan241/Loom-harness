/** Thin fetch wrapper for the Loom REST API. Errors carry the server's
 * `error` message and `error_type` so the UI can show them as they are. */

export class ApiError extends Error {
  readonly status: number;
  readonly errorType: string;

  constructor(message: string, status: number, errorType: string) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.errorType = errorType;
  }
}

type Query = Record<string, string | number | boolean | undefined | null>;

export interface RequestOptions {
  method?: "GET" | "POST" | "PUT" | "PATCH" | "DELETE";
  body?: unknown;
  query?: Query;
  signal?: AbortSignal;
}

function buildUrl(path: string, query?: Query): string {
  if (!query) return path;
  const qs = new URLSearchParams();
  for (const [key, value] of Object.entries(query)) {
    if (value !== undefined && value !== null && value !== "") qs.set(key, String(value));
  }
  const s = qs.toString();
  return s ? `${path}?${s}` : path;
}

/** Remove the "Validation: " style prefix the server puts on messages. */
function cleanMessage(message: string): string {
  return message.replace(/^(Validation|Permission denied|Not Found|Script error|DB error): /, "");
}

export async function request<T>(path: string, options: RequestOptions = {}): Promise<T> {
  const { method = "GET", body, query, signal } = options;
  const headers: Record<string, string> = { Accept: "application/json" };
  let payload: BodyInit | undefined;
  if (body instanceof FormData) {
    payload = body;
  } else if (body !== undefined) {
    headers["Content-Type"] = "application/json";
    payload = JSON.stringify(body);
  }

  const res = await fetch(buildUrl(path, query), {
    method,
    headers,
    body: payload,
    credentials: "include",
    signal,
  });

  if (!res.ok) {
    let message = res.statusText || `Request failed (${res.status})`;
    let errorType = "ServerError";
    try {
      const data = (await res.json()) as { error?: string; error_type?: string };
      if (data.error) message = cleanMessage(data.error);
      if (data.error_type) errorType = data.error_type;
    } catch {
      // not JSON — keep the status text
    }
    throw new ApiError(message, res.status, errorType);
  }

  if (res.status === 204) return undefined as T;
  return (await res.json()) as T;
}

export function errorMessage(error: unknown): string {
  if (error instanceof Error) return error.message;
  return String(error);
}
