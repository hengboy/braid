import type {
  AuthTokenInfo,
  CreateProjectRequest,
  ErrorBody,
  ErrorCode,
  HealthResponse,
  LogoutResponse,
  PairRequest,
  PairResponse,
  Project,
  Thread,
  Turn,
} from "@braid/protocol-ts";

export type FetchLike = (url: string, init?: RequestInit) => Promise<Response>;

export type HttpClientOptions = {
  baseUrl: string;
  /** Device token for `Authorization: Bearer`; omit to use the session cookie. */
  token?: string;
  fetchImpl?: FetchLike;
};

/** HTTP failure carrying the structured `ErrorBody` returned by the host. */
export class HttpError extends Error {
  readonly status: number;
  readonly code?: ErrorCode;
  readonly body?: ErrorBody;

  constructor(status: number, body?: ErrorBody) {
    super(body?.message ?? `HTTP ${status}`);
    this.name = "HttpError";
    this.status = status;
    this.code = body?.code;
    this.body = body;
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

async function readErrorBody(
  response: Response,
): Promise<ErrorBody | undefined> {
  try {
    const parsed: unknown = await response.json();
    if (!isRecord(parsed)) {
      return undefined;
    }
    const { code, message, detail } = parsed;
    if (typeof code !== "string" || typeof message !== "string") {
      return undefined;
    }
    return {
      code: code as ErrorCode,
      message,
      detail: typeof detail === "string" ? detail : null,
    };
  } catch {
    return undefined;
  }
}

/**
 * REST client for one host. It never stores the token: with a token it sends
 * `Authorization: Bearer`, otherwise it relies on the same-origin session
 * cookie via `credentials: "include"`.
 */
export class HttpClient {
  readonly baseUrl: string;

  private readonly token?: string;
  private readonly fetchImpl: FetchLike;

  constructor(options: HttpClientOptions) {
    this.baseUrl = options.baseUrl.replace(/\/+$/, "");
    this.token = options.token;
    this.fetchImpl = options.fetchImpl ?? ((url, init) => fetch(url, init));
  }

  health(): Promise<HealthResponse> {
    return this.send<HealthResponse>("GET", "/api/health");
  }

  /** Redeems a pairing code; the returned token must stay in memory only. */
  async pair(request: PairRequest): Promise<PairResponse> {
    return this.send<PairResponse>("POST", "/api/auth/pair", request);
  }

  logout(): Promise<LogoutResponse> {
    return this.send<LogoutResponse>("POST", "/api/auth/logout");
  }

  async listTokens(): Promise<AuthTokenInfo[]> {
    const response = await this.send<{ tokens: AuthTokenInfo[] }>(
      "GET",
      "/api/auth/tokens",
    );
    return response.tokens;
  }

  async revokeToken(tokenId: string): Promise<void> {
    await this.send<void>(
      "DELETE",
      `/api/auth/tokens/${encodeURIComponent(tokenId)}`,
    );
  }

  async listProjects(): Promise<Project[]> {
    const response = await this.send<{ projects: Project[] }>(
      "GET",
      "/api/projects",
    );
    return response.projects;
  }

  createProject(request: CreateProjectRequest): Promise<Project> {
    return this.send<Project>("POST", "/api/projects", request);
  }

  async listThreads(projectId: string): Promise<Thread[]> {
    const response = await this.send<{ threads: Thread[] }>(
      "GET",
      `/api/projects/${encodeURIComponent(projectId)}/threads`,
    );
    return response.threads;
  }

  async listTurns(threadId: string): Promise<Turn[]> {
    const response = await this.send<{ turns: Turn[] }>(
      "GET",
      `/api/threads/${encodeURIComponent(threadId)}/turns`,
    );
    return response.turns;
  }

  async getBlob(sha256: string): Promise<Blob> {
    const response = await this.fetchImpl(
      `${this.baseUrl}/api/blobs/${encodeURIComponent(sha256)}`,
      this.init("GET"),
    );
    if (!response.ok) {
      throw new HttpError(response.status, await readErrorBody(response));
    }
    return response.blob();
  }

  private init(method: string, body?: unknown): RequestInit {
    const headers: Record<string, string> = { accept: "application/json" };
    if (this.token) {
      headers.authorization = `Bearer ${this.token}`;
    }
    if (body !== undefined) {
      headers["content-type"] = "application/json";
    }
    const init: RequestInit = {
      method,
      headers,
      credentials: this.token ? "omit" : "include",
    };
    if (body !== undefined) {
      init.body = JSON.stringify(body);
    }
    return init;
  }

  private async send<T>(
    method: string,
    path: string,
    body?: unknown,
  ): Promise<T> {
    const response = await this.fetchImpl(
      `${this.baseUrl}${path}`,
      this.init(method, body),
    );
    if (!response.ok) {
      throw new HttpError(response.status, await readErrorBody(response));
    }
    if (response.status === 204) {
      return undefined as T;
    }
    return (await response.json()) as T;
  }
}
