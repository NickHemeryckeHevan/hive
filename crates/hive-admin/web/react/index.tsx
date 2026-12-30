// The Hive admin panel in React. All behaviour is in ../core; this only draws it.
import { Fragment, createContext, useContext, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react'
import type { ComponentType, ReactNode } from 'react'
import {
  Admin, cellClass, countOf, editorKeys, fieldLook, iconPath, jobLine, menuOf, shortCount, tickAll, titleOf, wayUrl,
} from '../core'
import type { Cell, Doomed, Form, Input, List, Person, Plugin, Screen, State, Store, Uploads } from '../core'
import '../core/admin.css'
import '../core/cells.css'

/** A screen of your own, shown for the cell it is registered under. */
export type OwnScreen = ComponentType<{ admin: Admin; cell: Cell }>
/** Your own editor for a field. Call `change` with the new text; the panel saves it with the form. */
export type FieldEditor = ComponentType<{ field: Input; value: string; change: (value: string) => void }>

export interface HiveAdminProps {
  /** Where the panel lives, the same as `Admin::at` on the server. */
  url?: string
  /** By key of the cell: `{ report: StockReport }`, or a model: `{ orders: OrderBoard }`. */
  screens?: Record<string, OwnScreen>
  /** By field, or by model and field: `{ 'orders.status': StatusEditor }`. */
  fields?: Record<string, FieldEditor>
}

const Fields = createContext<Record<string, FieldEditor>>({})

export function HiveAdmin({ url = '/admin', screens = {}, fields = {} }: HiveAdminProps) {
  const root = useRef<HTMLDivElement>(null)
  const known = useRef(screens)
  useEffect(() => { known.current = screens })
  const admin = useMemo(() => new Admin({ url, own: (key) => key in known.current }), [url])
  const state = useSyncExternalStore(admin.subscribe, admin.getState)
  useEffect(() => admin.attach(root.current!), [admin])
  return (
    <div className="hive-admin" ref={root}>
      <Fields value={fields}><Page admin={admin} state={state} screens={screens} /></Fields>
    </div>
  )
}

const Icon = ({ name }: { name: string }) =>
  <svg className="icon" viewBox="0 0 24 24" aria-hidden="true"><path d={iconPath(name)} /></svg>

const Badge = ({ n }: { n: number | null }) =>
  n ? <b className="badge">{shortCount(n)}<span className="sr"> waiting</span></b> : null

const Messages = ({ state }: { state: State }) => <>
  {state.notice && <div className="notice" role="status"><span>{state.notice}</span>
    {state.undo && <form method="post" data-do="undo" data-key={state.undo}><button>Undo</button></form>}</div>}
  {state.problem && <p className="problem" role="alert">{state.problem}</p>}
</>

function Page({ admin, state, screens }: { admin: Admin; state: State; screens: Record<string, OwnScreen> }) {
  const { view, me } = state
  if (view.kind === 'loading' || !me) return <p className="login busy" role="status">Loading…</p>
  if (view.kind === 'login') return <Login state={state} />
  if (view.kind === 'home') return <Home state={state} />
  return <Shell admin={admin} state={state}><Content key={view.id} admin={admin} state={state} screens={screens} /></Shell>
}

function Login({ state }: { state: State }) {
  return (
    <main className="login">
      <h1><span className="mark" />{state.me?.title}</h1>
      <Messages state={state} />
      <form method="post" data-do="login" className="card">
        <div className="field"><label htmlFor="name">Name</label>
          <input id="name" name="name" autoComplete="username" required autoFocus /></div>
        <div className="field"><label htmlFor="password">Password</label>
          <input id="password" name="password" type="password" autoComplete="current-password" required /></div>
        <button className="main">Log in</button>
      </form>
      {!!state.me?.ways.length && <div className="ways">{state.me.ways.map((way) =>
        <a key={way.key} className={`button way ${way.key}`} href={wayUrl(way)} data-leave="">{way.label}</a>)}</div>}
    </main>
  )
}

function Home({ state }: { state: State }) {
  const { me, home } = state
  if (!me?.user || !home) return null
  return (
    <div className="home">
      <header>
        <div className="brand"><span className="mark" /><b>{me.title}</b></div>
        <span className="who">{me.user.name}</span>
        {me.can_log_out && <form method="post" data-do="logout"><button><Icon name="leave" />Log out</button></form>}
      </header>
      <main>
        <h1 className="sr">Home</h1>
        <Messages state={state} />
        <ul className="cells" data-rings={home.rings} data-rows={home.rows}>
          <li className="cell middle"><div className="face">
            <span className="hello">Hello, {me.user.name}</span>
            <span className="waits">{home.waiting ? `${home.waiting} waiting` : 'Nothing waits'}</span>
          </div></li>
          {home.cells.map((cell) => (
            <li key={cell.key} className={cellClass(cell)}>
              <a className="face" href={cell.url}>
                <Icon name={cell.icon} /><span className="label">{cell.label}</span>
                <Badge n={cell.waiting} />
                {cell.problem && <span className="bad">can't read</span>}
              </a>
            </li>
          ))}
        </ul>
      </main>
    </div>
  )
}

function Shell({ admin, state, children }: { admin: Admin; state: State; children: ReactNode }) {
  const me = state.me!
  return <>
    <header className="bar">
      <button className="menu-button" type="button" popoverTarget="hive-admin-menu" aria-label="Menu"><Icon name="menu" /></button>
      <a className="home-link" href={`${admin.url}/`} aria-label={`${me.title}, home`}><span className="mark" /><b>{me.title}</b></a>
      <a className="who" href={`${admin.url}/_account`}><Icon name="person" /><span>{me.user?.name}</span></a>
      {me.can_log_out && <form method="post" data-do="logout"><button><Icon name="leave" /><span>Log out</span></button></form>}
    </header>
    <div className="shell">
      <nav className="side" id="hive-admin-menu" popover="auto" aria-label="Panel">
        <ul>
          {menuOf(state).map(({ cell, icon, active, first }) => (
            <li key={cell.key} className={first ? 'first' : undefined}>
              <a href={cell.url} title={cell.label} aria-current={active ? 'page' : undefined}>
                <Icon name={icon} /><span className="text">{cell.label}</span><Badge n={cell.waiting} />
              </a>
            </li>
          ))}
        </ul>
        <button className="fold" type="button" onClick={admin.fold}><Icon name="fold" /><span className="text">Fold menu</span></button>
      </nav>
      <main className="page" aria-busy={state.busy}>{children}</main>
    </div>
  </>
}

const Head = ({ state, children }: { state: State; children?: ReactNode }) =>
  <div className="head"><h1>{titleOf(state)}</h1>{children}</div>

const Crumb = ({ url, children }: { url: string; children: ReactNode }) =>
  <p className="crumb"><a href={url}>{children}</a></p>

function Content({ admin, state, screens }: { admin: Admin; state: State; screens: Record<string, OwnScreen> }) {
  const { view } = state
  switch (view.kind) {
    case 'list': return <><Messages state={state} /><Items state={state} list={view.list} /></>
    case 'form': return <Edit state={state} form={view.form} />
    case 'delete': return <Delete state={state} doomed={view.doomed} />
    case 'plugins': return <><Messages state={state} /><Plugins state={state} store={view.store} /></>
    case 'plugin': return <Settings admin={admin} state={state} plugin={view.plugin} />
    case 'screen': return <><Head state={state} /><Blocks screen={view.screen} /></>
    case 'own': {
      const Own = screens[view.cell.key]
      return <><Head state={state} />{Own && <Own admin={admin} cell={view.cell} />}</>
    }
    case 'person': return <FindPerson admin={admin} state={state} person={view.person} />
    case 'account': return <Account state={state} />
    case 'problem': return <><Head state={state} /><p><a href={`${admin.url}/`}>Back to {state.me?.title}</a></p></>
    default: return null
  }
}

function Items({ state, list }: { state: State; list: List }) {
  const { model, list_url } = list
  return <>
    <Head state={state}>
      {model.can_add && <a className="button main" href={`${list_url}add`}>Add {model.name.toLowerCase()}</a>}
    </Head>
    <div className="tools">
      <form className="search" role="search" action={list_url}>
        {list.hidden.map(([name, value]) => <input key={name} type="hidden" name={name} value={value} />)}
        <input type="search" name="q" defaultValue={list.search ?? ''} aria-label="Search" placeholder="Search" />
        <button>Search</button>
      </form>
      {list.filters.map((filter) => (
        <div key={filter.label} className="filter"><span>{filter.label}</span>
          {filter.links.map((link) => <a key={link.label} href={link.url} aria-current={link.active || undefined}>{link.label}</a>)}
        </div>
      ))}
    </div>
    {list.rows.length ? (
      <form action={`${list_url}delete`}>
        <div className="table"><table>
          <thead><tr>
            {!model.readonly && <th className="tick"><input type="checkbox" aria-label="Select all" onChange={(e) => tickAll(e.nativeEvent)} /></th>}
            {list.columns.map((c) => (
              <th key={c.url} className={c.number ? 'number' : undefined} aria-sort={c.sorted ?? undefined}>
                <a href={c.url}>{c.label}{c.sorted && (c.sorted === 'ascending' ? ' ↑' : ' ↓')}</a>
              </th>
            ))}
          </tr></thead>
          <tbody>
            {list.rows.map((row) => (
              <tr key={row.id}>
                {!model.readonly && <td className="tick"><input type="checkbox" name="id" value={row.id} aria-label={`Select ${row.title}`} /></td>}
                {row.cells.map((cell, i) => (
                  <td key={i} className={cell.number ? 'number' : undefined}>
                    {cell.link ? <a className="strong" href={row.url}>{cell.text || '(empty)'}</a>
                      : cell.bool ? <span className={cell.yes ? 'yes' : 'no'}>{cell.text}</span> : cell.text}
                  </td>
                ))}
              </tr>
            ))}
          </tbody>
        </table></div>
        <div className="foot">
          {!model.readonly && <button>Delete selected</button>}
          <span className="count">{countOf(list)}</span>
          {list.pages > 1 && <span className="pages">
            {list.previous && <a href={list.previous}>Previous</a>}
            Page {list.page} of {list.pages}
            {list.next && <a href={list.next}>Next</a>}
          </span>}
        </div>
      </form>
    ) : (
      <p className="empty">
        {list.total ? <>This page is empty. <a href={list_url}>Back to the first page</a></>
          : list.narrowed ? <>Nothing found. <a href={list_url}>Show all {model.plural.toLowerCase()}</a></>
            : <>No {model.plural.toLowerCase()} yet.</>}
      </p>
    )}
  </>
}

function Edit({ state, form }: { state: State; form: Form }) {
  const { model } = form
  return <>
    <Crumb url={form.list_url}>{model.plural}</Crumb>
    <Head state={state} />
    <Messages state={state} />
    <form method="post" data-do="save" className="card" noValidate>
      {form.inputs.map((input) => <Field key={input.name} owner={model.slug} input={input} />)}
      {!model.readonly && <div className="actions">
        <button className="main" disabled={state.busy}>Save</button>
        {form.new && <button name="_another" value="1" disabled={state.busy}>Save and add another</button>}
        {form.delete_url && <a className="danger" href={form.delete_url}>Delete</a>}
      </div>}
    </form>
  </>
}

function Field({ owner, input }: { owner: string; input: Input }) {
  const editors = useContext(Fields)
  const look = fieldLook(input)
  const own = editorKeys(owner, input).find((key) => key in editors)
  const Editor = own && input.editable ? editors[own] : null
  const shared = {
    id: look.id, name: input.name, defaultValue: input.value,
    'aria-invalid': input.error ? true : undefined, 'aria-describedby': look.describedBy,
  }
  const { defaultValue: _, ...box } = shared
  const label = <label htmlFor={look.id}>{input.label}{input.optional && <small>optional</small>}</label>
  return (
    <div className={input.error ? 'field wrong' : 'field'}>
      {Editor ? <><span className="label">{input.label}</span><OwnEditor Editor={Editor} input={input} /></>
        : look.tag === 'fixed' ? <><span className="label">{input.label}</span><div className="fixed">{look.fixed}</div></>
          : look.tag === 'check' ? <label className="check"><input {...box} type="checkbox" value="true" defaultChecked={input.value === 'true'} /> {input.label}</label>
            : look.tag === 'textarea' ? <>{label}<textarea {...shared} rows={input.kind === 'long' ? 8 : 5} className={input.kind === 'json' ? 'code' : undefined} spellCheck={input.kind !== 'json'} /></>
              : look.tag === 'select' ? <>{label}<select {...shared}>{look.options.map((o) => <option key={o.value} value={o.value}>{o.label}</option>)}</select></>
                : <>{label}<input {...shared} type={look.type} step={input.kind === 'datetime' ? 1 : undefined}
                  className={input.kind === 'number' ? 'short' : undefined} inputMode={input.kind === 'number' ? 'decimal' : undefined}
                  autoComplete={input.kind === 'secret' ? 'new-password' : undefined} placeholder={look.placeholder} /></>}
      {input.is_set && input.optional && <label className="check"><input type="checkbox" name={`_clear:${input.name}`} value="true" /> Remove the saved one</label>}
      {look.describedBy && <p className={input.error ? 'note bad' : 'note'} id={look.describedBy}>{input.error || input.help}</p>}
    </div>
  )
}

/** Keeps what your editor chose in a hidden field, so it goes with the form. */
function OwnEditor({ Editor, input }: { Editor: FieldEditor; input: Input }) {
  const [value, change] = useState(input.value)
  return <><Editor field={input} value={value} change={change} /><input type="hidden" name={input.name} value={value} /></>
}

function Delete({ state, doomed }: { state: State; doomed: Doomed }) {
  return <>
    <Crumb url={doomed.list_url}>{doomed.model.plural}</Crumb>
    <Head state={state} />
    <Messages state={state} />
    <form method="post" data-do="delete" className="card">
      <ul>{doomed.items.map((item) => <li key={item.id}>{item.title}</li>)}</ul>
      <p>{doomed.warning}</p>
      <div className="actions"><button className="danger" disabled={state.busy}>Delete</button> <a href={doomed.list_url}>Keep</a></div>
    </form>
  </>
}

const Switch = ({ plugin, busy }: { plugin: Plugin; busy: boolean }) => (
  <form method="post" data-do="switch" data-key={plugin.key}>
    <button className="switch" role="switch" name="on" value={String(!plugin.on)} aria-checked={plugin.on} aria-labelledby={`p-${plugin.key}`} disabled={busy} />
  </form>
)

/** What it does, what to know about it, and how it is. */
const About = ({ plugin }: { plugin: Plugin }) => <>
  <p>{plugin.about}</p>
  {plugin.needs.length > 0 && <ul className="needs">{plugin.needs.map((need) => <li key={need}>{need}</li>)}</ul>}
  {plugin.missing && <p className={plugin.on ? 'note bad' : 'note'}>{plugin.missing}</p>}
  {plugin.warning && <p className="note bad">{plugin.warning}</p>}
</>

/** Adding a plugin of your own. It does nothing until someone read what it asks for and said yes. */
const UploadPart = ({ uploads, busy }: { uploads: Uploads; busy: boolean }) => <>
  <details className="card">
    <summary>Upload a plugin</summary>
    <p>A <code>.wasm</code> file of at most {uploads.most}. First you see what it asks for; it does nothing until you say yes.</p>
    <p className="warn">Hive doesn&apos;t check plugins from others for security holes. Installing one is at your own risk.</p>
    <form method="post" data-do="upload">
      <div className="field"><label htmlFor="file">File</label><input id="file" type="file" name="file" accept=".wasm" required /></div>
      <button className="main" disabled={busy}>Upload</button>
    </form>
  </details>
  {uploads.waiting.map((one) => <section key={one.id} className="card plugin" aria-labelledby={`u-${one.id}`}>
    <div className="plugin-head"><span className="chip"><Icon name={one.icon} /></span><h2 id={`u-${one.id}`}>{one.name} <small>{one.version}</small></h2></div>
    <p className="note">Uploaded by {one.who}, {one.when}, {one.size}.{one.replaces && ` In place of version ${one.replaces}.`}</p>
    <p>{one.about}</p>
    <h3>What it asks for</h3>
    <ul className="asks">{one.asks.map((ask) => <li key={ask.text}>{ask.new && <><b className="badge">New</b> </>}{ask.text}</li>)}{!one.asks.length && <li>Nothing special.</li>}</ul>
    <p className="warn"><b>Not checked by Hive.</b> Nobody looked at this plugin for security holes. A mistake in it, or a bad intention, can leak what it sees or harm your site and your visitors. Only say yes if you know and trust its maker.</p>
    <form method="post" data-do="answer" data-key={one.id} className="actions"><button className="main" name="yes" value="true" disabled={busy}>Yes, install it</button> <button name="yes" value="false" disabled={busy}>No, throw it away</button></form>
  </section>)}
  {uploads.broken.map((one) => <div key={one.key} className="card row">
    <div><b>{one.name}</b> does not work.<p className="note bad">{one.why}</p></div>
    <form method="post" data-do="remove" data-key={one.key}><button className="danger" disabled={busy}>Remove</button></form>
  </div>)}
</>

function Plugins({ state, store }: { state: State; store: Store }) {
  return <>
    <Head state={state}>{store.person_url && <a className="button" href={store.person_url}>Find a person</a>}</Head>
    {store.uploads && <UploadPart uploads={store.uploads} busy={state.busy} />}
    {!store.groups.length && !store.uploads && <p className="empty">There are no plugins in this app yet. Add one in the code: <code>Admin::new().plugin(Redirects::new())</code></p>}
    {store.groups.map((group) => <section key={group.name}>
      <h2 className="group">{group.name}</h2>
      <ul className="plugins">
        {group.plugins.map((plugin) => (
          <li key={plugin.key} className={plugin.on ? 'card plugin is-on' : 'card plugin'}>
            <div className="plugin-head">
              <span className="chip"><Icon name={plugin.icon} /></span>
              <h2 id={`p-${plugin.key}`}>{plugin.name}</h2>
              <Switch plugin={plugin} busy={state.busy} />
            </div>
            <About plugin={plugin} />
            <div className="links">
              <a href={plugin.url}>{plugin.inputs.length ? 'Settings' : 'More'}</a>
              {plugin.screen_url && <a href={plugin.screen_url}>Open</a>}
            </div>
          </li>
        ))}
      </ul>
    </section>)}
    {store.log.length > 0 && <>
      <h2 className="group">Last changes</h2>
      <Table columns={['When', 'Who', 'What']} rows={store.log.map((line) => [line.when, line.who, line.what])} />
    </>}
  </>
}

function Settings({ admin, state, plugin }: { admin: Admin; state: State; plugin: Plugin }) {
  return <>
    <Crumb url={`${admin.url}/_plugins/`}>Plugins</Crumb>
    <Messages state={state} />
    <div className={plugin.on ? 'card plugin is-on' : 'card plugin'}>
      <div className="plugin-head">
        <span className="chip"><Icon name={plugin.icon} /></span>
        <h1 id={`p-${plugin.key}`}>{plugin.name}</h1>
        <Switch plugin={plugin} busy={state.busy} />
      </div>
      <About plugin={plugin} />
      {(plugin.screen_url || plugin.can_try) && <div className="links">
        {plugin.screen_url && <a href={plugin.screen_url}>Open</a>}
        {plugin.can_try && <form method="post" data-do="try" data-key={plugin.key}><button disabled={state.busy}>Try it</button></form>}
      </div>}
    </div>
    {plugin.inputs.length > 0 && <form method="post" data-do="settings" data-key={plugin.key} className="card" noValidate>
      {plugin.inputs.map((input) => <Field key={input.name} owner={plugin.key} input={input} />)}
      <div className="actions"><button className="main" disabled={state.busy}>Save</button></div>
    </form>}
    {plugin.jobs.length > 0 && <h2 className="group">Work in the background</h2>}
    {plugin.jobs.map((job) => <div key={job.key} className="card row">
      <div><b>{job.label}</b>, {job.every}<p className={job.ok ? 'note' : 'note bad'}>{jobLine(job)}</p></div>
      <form method="post" data-do="run" data-key={plugin.key}><button name="job" value={job.key} disabled={state.busy}>Run now</button></form>
    </div>)}
    {plugin.versions.length > 0 && <h2 className="group">Earlier settings</h2>}
    {plugin.versions.map((version) => <div key={version.id} className="card row">
      <div>Until {version.when}, changed by {version.who}<p className="note">Differs in: {version.changes}</p></div>
      <form method="post" data-do="put-back" data-key={plugin.key}><button name="version" value={version.id} disabled={state.busy}>Put back</button></form>
    </div>)}
    {plugin.uploaded && <>
      <h2 className="group">Uploaded</h2>
      <div className="card">
        <p>Version {plugin.uploaded.version}, {plugin.uploaded.size}. {plugin.uploaded.who} said yes to it, {plugin.uploaded.when}.</p>
        <p className="warn">Hive doesn&apos;t check plugins from others for security holes.</p>
        <details><summary>Remove this plugin</summary>
          <p>Its settings and everything it keeps are deleted too. This can&apos;t be undone.</p>
          <form method="post" data-do="remove" data-key={plugin.key}><button className="danger" disabled={state.busy}>Remove</button></form>
        </details>
      </div>
    </>}
  </>
}

/** What plugins keep about someone. */
function FindPerson({ admin, state, person }: { admin: Admin; state: State; person: Person | null }) {
  return <>
    <Crumb url={`${admin.url}/_plugins/`}>Plugins</Crumb>
    <Head state={state} />
    <Messages state={state} />
    <p>See, download or erase what plugins keep about someone. Your own lists are not part of this.</p>
    <form method="post" data-do="find" className="tools"><div className="search">
      <input type="email" name="email" defaultValue={person?.email} aria-label="Email address" placeholder="Email address" required />
      <button disabled={state.busy}>Find</button>
    </div></form>
    {person && person.failed.length > 0 && <p className="problem" role="alert">No answer from: {person.failed.join(', ')}. There can be more than is shown here.</p>}
    {person?.found.map((one, i) => <div key={i} className="card">
      <h2>{one.plugin}: {one.what}</h2>
      <dl className="facts">{one.lines.map(([name, value]) => <Fragment key={name}><dt>{name}</dt><dd>{value}</dd></Fragment>)}</dl>
    </div>)}
    {person && !person.found.length && <p className="empty">Nothing found. Asked: {person.asked.join(', ')}.</p>}
    {person?.export_url && <form method="post" data-do="erase" className="card">
      <input type="hidden" name="email" value={person.email} />
      <label className="check"><input type="checkbox" required /> Erase all of this. It can't be undone.</label>
      <div className="actions"><button className="danger" disabled={state.busy}>Erase</button> <a className="button" href={person.export_url} download="person.json">Download</a></div>
    </form>}
  </>
}

const Table = ({ columns, rows }: { columns: string[]; rows: string[][] }) => (
  <div className="table"><table>
    <thead><tr>{columns.map((c) => <th key={c}>{c}</th>)}</tr></thead>
    <tbody>{rows.map((row, r) => <tr key={r}>{row.map((text, c) => <td key={c}>{text}</td>)}</tr>)}</tbody>
  </table></div>
)

/** Texts and tables that a plugin made on the server. */
const Blocks = ({ screen }: { screen: Screen }) => screen.blocks.map((block, i) =>
  block.kind === 'text' ? <p key={i}>{block.text}</p>
    : block.kind === 'page' ? <iframe key={i} className="tool" src={block.url} title={block.label} />
    : !block.rows.length ? <p key={i} className="empty">{block.empty}</p>
      : <Table key={i} columns={block.columns} rows={block.rows} />)

function Account({ state }: { state: State }) {
  const me = state.me!
  return <>
    <Head state={state} />
    <div className="card">
      <p>You are logged in as <b>{me.user?.name}</b>.</p>
      {me.about?.map((line) => <p key={line}>{line}</p>)}
      {me.can_log_out && <form method="post" data-do="logout"><button>Log out</button></form>}
    </div>
  </>
}
