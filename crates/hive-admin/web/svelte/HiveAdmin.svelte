<script lang="ts">
  import { onMount, setContext, untrack } from 'svelte'
  import { Admin, cellClass, menuOf, shortCount, wayUrl } from '../core'
  import type { HiveAdminProps } from './index'
  import Icon from './Icon.svelte'
  import Messages from './Messages.svelte'
  import Page from './Page.svelte'

  const { url = '/admin', screens = {}, fields = {} }: HiveAdminProps = $props()
  const admin = new Admin({ url: untrack(() => url), own: (key) => key in screens })
  let now = $state.raw(admin.state)
  let root: HTMLElement
  setContext('hive-admin-fields', () => fields)

  onMount(() => {
    const stops = [admin.subscribe(() => { now = admin.state }), admin.attach(root)]
    return () => { for (const stop of stops) stop() }
  })
  const me = $derived(now.me)
</script>

{#snippet badge(n: number | null)}
  {#if n}<b class="badge">{shortCount(n)}<span class="sr"> waiting</span></b>{/if}
{/snippet}

<div class="hive-admin" bind:this={root}>
  {#if now.view.kind === 'loading' || !me}
    <p class="login busy" role="status">Loading…</p>
  {:else if now.view.kind === 'login'}
    <main class="login">
      <h1><span class="mark"></span>{me.title}</h1>
      <Messages {now} />
      <form method="post" data-do="login" class="card">
        <div class="field"><label for="name">Name</label>
          <!-- svelte-ignore a11y_autofocus -->
          <input id="name" name="name" autocomplete="username" required autofocus></div>
        <div class="field"><label for="password">Password</label>
          <input id="password" name="password" type="password" autocomplete="current-password" required></div>
        <button class="main">Log in</button>
      </form>
      {#if me.ways.length}
        <div class="ways">
          {#each me.ways as way (way.key)}<a class="button way {way.key}" href={wayUrl(way)} data-leave>{way.label}</a>{/each}
        </div>
      {/if}
    </main>
  {:else if now.view.kind === 'home' && now.home}
    <div class="home">
      <header>
        <div class="brand"><span class="mark"></span><b>{me.title}</b></div>
        <span class="who">{me.user?.name}</span>
        {#if me.can_log_out}<form method="post" data-do="logout"><button><Icon name="leave" />Log out</button></form>{/if}
      </header>
      <main>
        <h1 class="sr">Home</h1>
        <Messages {now} />
        <ul class="cells" data-rings={now.home.rings} data-rows={now.home.rows}>
          <li class="cell middle"><div class="face">
            <span class="hello">Hello, {me.user?.name}</span>
            <span class="waits">{now.home.waiting ? `${now.home.waiting} waiting` : 'Nothing waits'}</span>
          </div></li>
          {#each now.home.cells as cell (cell.key)}
            <li class={cellClass(cell)}>
              <a class="face" href={cell.url}>
                <Icon name={cell.icon} /><span class="label">{cell.label}</span>
                {@render badge(cell.waiting)}
                {#if cell.problem}<span class="bad">can't read</span>{/if}
              </a>
            </li>
          {/each}
        </ul>
      </main>
    </div>
  {:else}
    <header class="bar">
      <button class="menu-button" type="button" popovertarget="hive-admin-menu" aria-label="Menu"><Icon name="menu" /></button>
      <a class="home-link" href="{admin.url}/" aria-label="{me.title}, home"><span class="mark"></span><b>{me.title}</b></a>
      <a class="who" href="{admin.url}/_account"><Icon name="person" /><span>{me.user?.name}</span></a>
      {#if me.can_log_out}<form method="post" data-do="logout"><button><Icon name="leave" /><span>Log out</span></button></form>{/if}
    </header>
    <div class="shell">
      <nav id="hive-admin-menu" class="side" popover="auto" aria-label="Panel">
        <ul>
          {#each menuOf(now) as item (item.cell.key)}
            <li class={{ first: item.first }}>
              <a href={item.cell.url} title={item.cell.label} aria-current={item.active ? 'page' : undefined}>
                <Icon name={item.icon} /><span class="text">{item.cell.label}</span>{@render badge(item.cell.waiting)}
              </a>
            </li>
          {/each}
        </ul>
        <button class="fold" type="button" onclick={admin.fold}><Icon name="fold" /><span class="text">Fold menu</span></button>
      </nav>
      <main class="page" aria-busy={now.busy}>
        {#key now.view.id}<Page {admin} {now} {screens} />{/key}
      </main>
    </div>
  {/if}
</div>
