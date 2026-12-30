// What the server sends (crates/hive-admin/src/panel.rs). Texts are ready to show.

export interface Me {
  title: string
  url: string
  user: { name: string; full: boolean } | null
  about: string[] | null
  /** The app's own login page, if it has one. */
  login_url: string | null
  can_log_out: boolean
  /** Buttons for the login page, next to the name and password. */
  ways: Way[]
  /** Why logging in with one of those did not work; only the first time you ask. */
  problem: string | null
}

export interface Way { key: 'google' | 'microsoft'; label: string; url: string }

export interface Cell {
  key: string
  kind: 'model' | 'plugin' | 'own' | 'account' | 'store'
  label: string
  url: string
  icon: string
  group: string
  tone: number
  waiting: number | null
  problem: boolean
}

export interface Home { cells: Cell[]; waiting: number; rings: number; rows: number }

export interface Model { slug: string; name: string; plural: string; readonly: boolean; can_add: boolean }

export interface Link { label: string; url: string; active: boolean }

export interface List {
  model: Model
  list_url: string
  columns: { label: string; url: string; sorted: 'ascending' | 'descending' | null; number: boolean }[]
  filters: { label: string; links: Link[] }[]
  rows: {
    id: string
    title: string
    url: string
    cells: { text: string; link: boolean; number: boolean; bool: boolean; yes: boolean }[]
  }[]
  hidden: [string, string][]
  search: string | null
  narrowed: boolean
  total: number
  page: number
  pages: number
  previous: string | null
  next: string | null
}

export interface Input {
  name: string
  label: string
  help: string
  kind: 'text' | 'long' | 'number' | 'bool' | 'maybe' | 'date' | 'datetime' | 'choice' | 'json' | 'secret'
  choices: string[]
  optional: boolean
  editable: boolean
  value: string
  is_set: boolean
  error: string | null
}

export interface Form {
  model: Model
  list_url: string
  delete_url: string | null
  new: boolean
  heading: string
  inputs: Input[]
  problem: string | null
}

export interface Doomed { model: Model; list_url: string; items: { id: string; title: string }[]; warning: string }

export interface Plugin {
  key: string
  name: string
  about: string
  icon: string
  on: boolean
  /** What to know before it is switched on. */
  needs: string[]
  missing: string | null
  warning: string | null
  jobs: Job[]
  can_try: boolean
  versions: Version[]
  url: string
  screen_url: string | null
  inputs: Input[]
  problem: string | null
  /** Only for one that people uploaded: `who` said yes to it. */
  uploaded: { version: string; size: string; when: string; who: string } | null
}

export interface Job {
  key: string
  label: string
  every: string
  running: boolean
  last: string | null
  ok: boolean
  said: string
}

export interface Version { id: string; when: string; who: string; changes: string }

export interface Store {
  groups: { name: string; plugins: Plugin[] }[]
  person_url: string | null
  log: { when: string; who: string; what: string }[]
  /** `null`: this app has no uploads. */
  uploads: Uploads | null
}

export interface Uploads {
  /** They do nothing until someone says yes. */
  waiting: Upload[]
  /** Someone said yes to these, but they can't be started. */
  broken: { key: string; name: string; why: string }[]
  /** How large a file may be, in words. */
  most: string
}

export interface Upload {
  id: string
  key: string
  name: string
  version: string
  about: string
  icon: string
  /** The version that is here now. */
  replaces: string | null
  size: string
  who: string
  when: string
  asks: { text: string; new: boolean }[]
}

export interface Person {
  email: string
  asked: string[]
  found: { plugin: string; what: string; lines: [string, string][] }[]
  failed: string[]
  export_url: string | null
}

export type Block =
  | { kind: 'text'; text: string }
  | { kind: 'table'; columns: string[]; rows: string[][]; empty: string }
  | { kind: 'page'; url: string; label: string }

export interface Screen { key: string; label: string; blocks: Block[] }
