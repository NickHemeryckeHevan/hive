<script setup lang="ts">
import { onMounted, onUnmounted, provide, shallowRef, useTemplateRef } from 'vue'
import { Admin, cellClass, menuOf, shortCount, wayUrl } from '../core'
import type { HiveAdminProps } from './index'
import Icon from './Icon.vue'
import Messages from './Messages.vue'
import Page from './Page.vue'

const props = withDefaults(defineProps<HiveAdminProps>(), { url: '/admin', screens: () => ({}), fields: () => ({}) })
const admin = new Admin({ url: props.url, own: (key) => key in props.screens })
const state = shallowRef(admin.state)
const root = useTemplateRef<HTMLElement>('root')
provide('hive-admin-fields', () => props.fields)

const stops = [admin.subscribe(() => { state.value = admin.state })]
onMounted(() => { stops.push(admin.attach(root.value!)) })
onUnmounted(() => { for (const stop of stops) stop() })
</script>

<template>
  <div ref="root" class="hive-admin">
    <p v-if="state.view.kind === 'loading' || !state.me" class="login busy" role="status">Loading…</p>

    <main v-else-if="state.view.kind === 'login'" class="login">
      <h1><span class="mark" />{{ state.me.title }}</h1>
      <Messages :state="state" />
      <form method="post" data-do="login" class="card">
        <div class="field"><label for="name">Name</label>
          <input id="name" name="name" autocomplete="username" required autofocus></div>
        <div class="field"><label for="password">Password</label>
          <input id="password" name="password" type="password" autocomplete="current-password" required></div>
        <button class="main">Log in</button>
      </form>
      <div v-if="state.me.ways.length" class="ways">
        <a v-for="way in state.me.ways" :key="way.key" class="button way" :class="way.key" :href="wayUrl(way)" data-leave>{{ way.label }}</a>
      </div>
    </main>

    <div v-else-if="state.view.kind === 'home' && state.home" class="home">
      <header>
        <div class="brand"><span class="mark" /><b>{{ state.me.title }}</b></div>
        <span class="who">{{ state.me.user?.name }}</span>
        <form v-if="state.me.can_log_out" method="post" data-do="logout"><button><Icon name="leave" />Log out</button></form>
      </header>
      <main>
        <h1 class="sr">Home</h1>
        <Messages :state="state" />
        <ul class="cells" :data-rings="state.home.rings" :data-rows="state.home.rows">
          <li class="cell middle"><div class="face">
            <span class="hello">Hello, {{ state.me.user?.name }}</span>
            <span class="waits">{{ state.home.waiting ? `${state.home.waiting} waiting` : 'Nothing waits' }}</span>
          </div></li>
          <li v-for="cell in state.home.cells" :key="cell.key" :class="cellClass(cell)">
            <a class="face" :href="cell.url">
              <Icon :name="cell.icon" /><span class="label">{{ cell.label }}</span>
              <b v-if="cell.waiting" class="badge">{{ shortCount(cell.waiting) }}<span class="sr"> waiting</span></b>
              <span v-if="cell.problem" class="bad">can't read</span>
            </a>
          </li>
        </ul>
      </main>
    </div>

    <template v-else>
      <header class="bar">
        <button class="menu-button" type="button" popovertarget="hive-admin-menu" aria-label="Menu"><Icon name="menu" /></button>
        <a class="home-link" :href="`${admin.url}/`" :aria-label="`${state.me.title}, home`"><span class="mark" /><b>{{ state.me.title }}</b></a>
        <a class="who" :href="`${admin.url}/_account`"><Icon name="person" /><span>{{ state.me.user?.name }}</span></a>
        <form v-if="state.me.can_log_out" method="post" data-do="logout"><button><Icon name="leave" /><span>Log out</span></button></form>
      </header>
      <div class="shell">
        <nav id="hive-admin-menu" class="side" popover="auto" aria-label="Panel">
          <ul>
            <li v-for="item in menuOf(state)" :key="item.cell.key" :class="{ first: item.first }">
              <a :href="item.cell.url" :title="item.cell.label" :aria-current="item.active ? 'page' : undefined">
                <Icon :name="item.icon" /><span class="text">{{ item.cell.label }}</span>
                <b v-if="item.cell.waiting" class="badge">{{ shortCount(item.cell.waiting) }}<span class="sr"> waiting</span></b>
              </a>
            </li>
          </ul>
          <button class="fold" type="button" @click="admin.fold"><Icon name="fold" /><span class="text">Fold menu</span></button>
        </nav>
        <main class="page" :aria-busy="state.busy"><Page :key="state.view.id" :admin="admin" :state="state" :screens="screens" /></main>
      </div>
    </template>
  </div>
</template>
