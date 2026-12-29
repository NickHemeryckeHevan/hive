// The JSON of the panel. Also for screens of your own: `admin.api.get('models/orders/items?q=ada')`.

/** The server said no. `fields` says what is wrong with each field of a form. */
export class Refused extends Error {
  readonly status: number
  readonly fields: Record<string, string>
  constructor(message: string, status: number, fields: Record<string, string> = {}) {
    super(message)
    this.status = status
    this.fields = fields
  }
}

export class Api {
  readonly base: string
  constructor(url: string) {
    this.base = `${url}/api/`
  }

  get<T>(path: string, signal?: AbortSignal): Promise<T> {
    return this.send<T>('GET', path, undefined, signal)
  }

  async send<T>(method: string, path: string, body?: unknown, signal?: AbortSignal): Promise<T> {
    let answer: Response
    try {
      answer = await fetch(this.base + path, {
        method,
        signal,
        headers: body === undefined ? {} : { 'content-type': 'application/json' },
        body: body === undefined ? undefined : JSON.stringify(body),
      })
    } catch (e) {
      if (signal?.aborted) throw e
      throw new Refused('No connection. Try again.', 0)
    }
    const data = await answer.json().catch(() => null)
    if (!answer.ok || data === null) {
      throw new Refused(data?.error ?? `Something went wrong (${answer.status}).`, answer.status, data?.fields)
    }
    return data as T
  }
}
