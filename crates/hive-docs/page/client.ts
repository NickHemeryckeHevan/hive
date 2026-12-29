
/** An answer that is not 2xx. `fields` says per field what is wrong, for a form. */
export class ApiError extends Error {
  readonly status: number;
  readonly fields: Record<string, string>;
  /** To find it in the log of the API. */
  readonly requestId: string | undefined;

  constructor(status: number, message: string, fields?: Record<string, string>, requestId?: string) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.fields = fields ?? {};
    this.requestId = requestId;
  }
}

export interface ApiOptions {
  /** Address of the API, such as `https://api.example.com`. Default: the one of this page. */
  base?: string;
  /** Extra headers, such as `authorization`. A function is asked for every call. */
  headers?: Record<string, string> | (() => Record<string, string>);
  /** Send cookies to another address too: `"include"`. */
  credentials?: "omit" | "same-origin" | "include";
  fetch?: typeof fetch;
}

type Reads = "json" | "text" | "none" | "any";
interface Sent {
  query?: object | undefined;
  json?: unknown;
  form?: object;
  files?: FormData;
}

const escapePath = (path: string) => path.split("/").map(encodeURIComponent).join("/");

function pairs(values: object): URLSearchParams {
  const out = new URLSearchParams();
  for (const [name, value] of Object.entries(values)) {
    if (value !== undefined && value !== null) out.append(name, String(value));
  }
  return out;
}

export function createApi(options: ApiOptions = {}) {
  async function call<T>(method: string, path: string, reads: Reads, sent: Sent = {}): Promise<T> {
    const extra = typeof options.headers === "function" ? options.headers() : options.headers;
    const headers: Record<string, string> = { accept: "application/json", ...extra };
    let body: string | URLSearchParams | FormData | null = null;
    if (sent.json !== undefined) {
      headers["content-type"] = "application/json";
      body = JSON.stringify(sent.json);
    } else if (sent.form) {
      body = pairs(sent.form);
    } else if (sent.files) {
      body = sent.files;
    }
    const query = sent.query ? pairs(sent.query).toString() : "";
    const url = (options.base ?? "").replace(/\/$/, "") + path + (query && `?${query}`);
    const answer = await (options.fetch ?? fetch)(url, {
      method,
      headers,
      body,
      credentials: options.credentials ?? "same-origin",
    });
    if (!answer.ok) {
      const problem = await answer.json().catch(() => ({}));
      throw new ApiError(
        answer.status,
        problem.error ?? answer.statusText,
        problem.fields,
        problem.request_id,
      );
    }
    if (reads === "none") return undefined as T;
    if (reads === "text") return (await answer.text()) as T;
    const isJson = answer.headers.get("content-type")?.includes("json");
    return (reads === "json" || isJson ? await answer.json() : await answer.text()) as T;
  }

  return {
