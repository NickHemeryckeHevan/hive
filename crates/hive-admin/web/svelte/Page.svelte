<script lang="ts">
  // Everything beside the menu. `now.view.kind` says what.
  import { jobLine, titleOf } from '../core'
  import type { Admin, State } from '../core'
  import type { OwnScreen } from './index'
  import DataTable from './DataTable.svelte'
  import Field from './Field.svelte'
  import FindPerson from './FindPerson.svelte'
  import Items from './Items.svelte'
  import Messages from './Messages.svelte'
  import PluginHead from './PluginHead.svelte'
  import UploadPart from './UploadPart.svelte'

  const { admin, now, screens }: { admin: Admin; now: State; screens: Record<string, OwnScreen> } = $props()
  const view = $derived(now.view)
  const title = $derived(titleOf(now))
  const form = $derived(view.kind === 'form' ? view.form : null)
  const doomed = $derived(view.kind === 'delete' ? view.doomed : null)
  const store = $derived(view.kind === 'plugins' ? view.store : null)
  const plugin = $derived(view.kind === 'plugin' ? view.plugin : null)
  const Own = $derived(view.kind === 'own' ? screens[view.cell.key] : null)
</script>

{#snippet crumb(url: string, label: string)}<p class="crumb"><a href={url}>{label}</a></p>{/snippet}
{#snippet head()}<div class="head"><h1>{title}</h1></div>{/snippet}

{#if view.kind === 'list'}
  <Messages {now} />
  <Items list={view.list} />
{:else if form}
  {@render crumb(form.list_url, form.model.plural)}
  {@render head()}
  <Messages {now} />
  <form method="post" data-do="save" class="card" novalidate>
    {#each form.inputs as input (input.name)}<Field owner={form.model.slug} {input} />{/each}
    {#if !form.model.readonly}
      <div class="actions">
        <button class="main" disabled={now.busy}>Save</button>
        {#if form.new}<button name="_another" value="1" disabled={now.busy}>Save and add another</button>{/if}
        {#if form.delete_url}<a class="danger" href={form.delete_url}>Delete</a>{/if}
      </div>
    {/if}
  </form>
{:else if doomed}
  {@render crumb(doomed.list_url, doomed.model.plural)}
  {@render head()}
  <Messages {now} />
  <form method="post" data-do="delete" class="card">
    <ul>{#each doomed.items as item (item.id)}<li>{item.title}</li>{/each}</ul>
    <p>This can't be undone.</p>
    <div class="actions"><button class="danger" disabled={now.busy}>Delete</button> <a href={doomed.list_url}>Keep</a></div>
  </form>
{:else if store}
  <Messages {now} />
  <div class="head"><h1>{title}</h1>{#if store.person_url}<a class="button" href={store.person_url}>Find a person</a>{/if}</div>
  {#if store.uploads}<UploadPart uploads={store.uploads} busy={now.busy} />{/if}
  {#each store.groups as group (group.name)}
    <section>
      <h2 class="group">{group.name}</h2>
      <ul class="plugins">
        {#each group.plugins as plugin (plugin.key)}
          <li class={['card plugin', plugin.on && 'is-on']}>
            <PluginHead {plugin} busy={now.busy} heading="h2" />
            <div class="links">
              <a href={plugin.url}>{plugin.inputs.length ? 'Settings' : 'More'}</a>
              {#if plugin.screen_url}<a href={plugin.screen_url}>Open</a>{/if}
            </div>
          </li>
        {/each}
      </ul>
    </section>
  {:else}
    {#if !store.uploads}<p class="empty">There are no plugins in this app yet. Add one in the code: <code>Admin::new().plugin(Redirects::new())</code></p>{/if}
  {/each}
  {#if store.log.length}
    <h2 class="group">Last changes</h2>
    <DataTable columns={['When', 'Who', 'What']} rows={store.log.map((line) => [line.when, line.who, line.what])} />
  {/if}
{:else if plugin}
  {@render crumb(`${admin.url}/_plugins/`, 'Plugins')}
  <Messages {now} />
  <div class={['card plugin', plugin.on && 'is-on']}>
    <PluginHead {plugin} busy={now.busy} heading="h1" />
    {#if plugin.screen_url || plugin.can_try}
      <div class="links">
        {#if plugin.screen_url}<a href={plugin.screen_url}>Open</a>{/if}
        {#if plugin.can_try}<form method="post" data-do="try" data-key={plugin.key}><button disabled={now.busy}>Try it</button></form>{/if}
      </div>
    {/if}
  </div>
  {#if plugin.inputs.length}
    <form method="post" data-do="settings" data-key={plugin.key} class="card" novalidate>
      {#each plugin.inputs as input (input.name)}<Field owner={plugin.key} {input} />{/each}
      <div class="actions"><button class="main" disabled={now.busy}>Save</button></div>
    </form>
  {/if}
  {#if plugin.jobs.length}<h2 class="group">Work in the background</h2>{/if}
  {#each plugin.jobs as job (job.key)}
    <div class="card row">
      <div><b>{job.label}</b>, {job.every}<p class={['note', !job.ok && 'bad']}>{jobLine(job)}</p></div>
      <form method="post" data-do="run" data-key={plugin.key}><button name="job" value={job.key} disabled={now.busy}>Run now</button></form>
    </div>
  {/each}
  {#if plugin.versions.length}<h2 class="group">Earlier settings</h2>{/if}
  {#each plugin.versions as version (version.id)}
    <div class="card row">
      <div>Until {version.when}, changed by {version.who}<p class="note">Differs in: {version.changes}</p></div>
      <form method="post" data-do="put-back" data-key={plugin.key}><button name="version" value={version.id} disabled={now.busy}>Put back</button></form>
    </div>
  {/each}
  {#if plugin.uploaded}
    <h2 class="group">Uploaded</h2>
    <div class="card">
      <p>Version {plugin.uploaded.version}, {plugin.uploaded.size}. {plugin.uploaded.who} said yes to it, {plugin.uploaded.when}.</p>
      <p class="warn">Hive doesn't check plugins from others for security holes.</p>
      <details><summary>Remove this plugin</summary>
        <p>Its settings and everything it keeps are deleted too. This can't be undone.</p>
        <form method="post" data-do="remove" data-key={plugin.key}><button class="danger" disabled={now.busy}>Remove</button></form>
      </details>
    </div>
  {/if}
{:else if view.kind === 'person'}
  {@render crumb(`${admin.url}/_plugins/`, 'Plugins')}
  {@render head()}
  <Messages {now} />
  <FindPerson person={view.person} busy={now.busy} />
{:else}
  {@render head()}
  {#if view.kind === 'own'}
    {#if Own}<Own {admin} cell={view.cell} />{/if}
  {:else if view.kind === 'screen'}
    <!-- Texts and tables that a plugin made on the server. -->
    {#each view.screen.blocks as block}
      {#if block.kind === 'text'}<p>{block.text}</p>
      {:else if block.kind === 'page'}<iframe class="tool" src={block.url} title={block.label}></iframe>
      {:else if !block.rows.length}<p class="empty">{block.empty}</p>
      {:else}<DataTable columns={block.columns} rows={block.rows} />{/if}
    {/each}
  {:else if view.kind === 'account'}
    <div class="card">
      <p>You are logged in as <b>{now.me?.user?.name}</b>.</p>
      {#each now.me?.about ?? [] as line}<p>{line}</p>{/each}
      {#if now.me?.can_log_out}<form method="post" data-do="logout"><button>Log out</button></form>{/if}
    </div>
  {:else}
    <p><a href="{admin.url}/">Back to {now.me?.title}</a></p>
  {/if}
{/if}
