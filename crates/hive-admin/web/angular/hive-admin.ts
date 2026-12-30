import { NgComponentOutlet, NgTemplateOutlet } from '@angular/common'
import {
  Component, ElementRef, afterNextRender, computed, inject, input, signal, viewChild, DestroyRef,
} from '@angular/core'
import type { OnInit } from '@angular/core'
import { DomSanitizer } from '@angular/platform-browser'
import type { SafeResourceUrl } from '@angular/platform-browser'
import { Admin, cellClass, menuOf, shortCount, titleOf, wayUrl } from '../core'
import type { State } from '../core'
import { Field } from './field'
import { Items } from './items'
import { FIELD_EDITORS } from './own'
import type { FieldEditors, OwnScreens } from './own'
import { DataTable, Icon, Messages } from './parts'
import { FindPerson, PluginPage, Plugins } from './plugins'

@Component({
  selector: 'hive-admin',
  imports: [DataTable, Field, FindPerson, Icon, Items, Messages, NgComponentOutlet, NgTemplateOutlet, PluginPage, Plugins],
  providers: [{ provide: FIELD_EDITORS, useFactory: () => inject(HiveAdmin).fields }],
  template: `
    @let s = now();
    @let view = s.view;
    @let me = s.me;

    <ng-template #badge let-n>
      @if (n) { <b class="badge">{{ shortCount(n) }}<span class="sr"> waiting</span></b> }
    </ng-template>

    <div class="hive-admin" #root>
      @if (view.kind === 'loading' || !me) {
        <p class="login busy" role="status">Loading…</p>
      } @else if (view.kind === 'login') {
        <main class="login">
          <h1><span class="mark"></span>{{ me.title }}</h1>
          <hive-messages [now]="s" />
          <form method="post" data-do="login" class="card">
            <div class="field"><label for="name">Name</label>
              <input id="name" name="name" autocomplete="username" required autofocus></div>
            <div class="field"><label for="password">Password</label>
              <input id="password" name="password" type="password" autocomplete="current-password" required></div>
            <button class="main">Log in</button>
          </form>
          @if (me.ways.length) {
            <div class="ways">
              @for (way of me.ways; track way.key) { <a [class]="'button way ' + way.key" [href]="wayUrl(way)" data-leave>{{ way.label }}</a> }
            </div>
          }
        </main>
      } @else if (view.kind === 'home') {
        <div class="home">
          <header>
            <div class="brand"><span class="mark"></span><b>{{ me.title }}</b></div>
            <span class="who">{{ me.user?.name }}</span>
            @if (me.can_log_out) { <form method="post" data-do="logout"><button><svg hiveIcon="leave"></svg>Log out</button></form> }
          </header>
          <main>
            <h1 class="sr">Home</h1>
            <hive-messages [now]="s" />
            @if (s.home; as home) {
              <ul class="cells" [attr.data-rings]="home.rings" [attr.data-rows]="home.rows">
                <li class="cell middle"><div class="face">
                  <span class="hello">Hello, {{ me.user?.name }}</span>
                  <span class="waits">{{ home.waiting ? home.waiting + ' waiting' : 'Nothing waits' }}</span>
                </div></li>
                @for (cell of home.cells; track cell.key) {
                  <li [class]="cellClass(cell)">
                    <a class="face" [href]="cell.url">
                      <svg [hiveIcon]="cell.icon"></svg><span class="label">{{ cell.label }}</span>
                      <ng-container *ngTemplateOutlet="badge; context: { $implicit: cell.waiting }" />
                      @if (cell.problem) { <span class="bad">can't read</span> }
                    </a>
                  </li>
                }
              </ul>
            }
          </main>
        </div>
      } @else {
        <header class="bar">
          <button class="menu-button" type="button" popovertarget="hive-admin-menu" aria-label="Menu"><svg hiveIcon="menu"></svg></button>
          <a class="home-link" [href]="admin.url + '/'" [attr.aria-label]="me.title + ', home'"><span class="mark"></span><b>{{ me.title }}</b></a>
          <a class="who" [href]="admin.url + '/_account'"><svg hiveIcon="person"></svg><span>{{ me.user?.name }}</span></a>
          @if (me.can_log_out) { <form method="post" data-do="logout"><button><svg hiveIcon="leave"></svg><span>Log out</span></button></form> }
        </header>
        <div class="shell">
          <nav id="hive-admin-menu" class="side" popover="auto" aria-label="Panel">
            <ul>
              @for (item of menu(); track item.cell.key) {
                <li [class.first]="item.first">
                  <a [href]="item.cell.url" [title]="item.cell.label" [attr.aria-current]="item.active ? 'page' : null">
                    <svg [hiveIcon]="item.icon"></svg><span class="text">{{ item.cell.label }}</span>
                    <ng-container *ngTemplateOutlet="badge; context: { $implicit: item.cell.waiting }" />
                  </a>
                </li>
              }
            </ul>
            <button class="fold" type="button" (click)="admin.fold()"><svg hiveIcon="fold"></svg><span class="text">Fold menu</span></button>
          </nav>
          <!-- A new view starts afresh, with the values of its own fields. -->
          <main class="page" [attr.aria-busy]="s.busy">@for (id of [view.id]; track id) {
            @switch (view.kind) {
              @case ('list') {
                <hive-messages [now]="s" />
                <hive-items [list]="view.list" />
              }
              @case ('form') {
                @let form = view.form;
                <p class="crumb"><a [href]="form.list_url">{{ form.model.plural }}</a></p>
                <div class="head"><h1>{{ title() }}</h1></div>
                <hive-messages [now]="s" />
                <form method="post" data-do="save" class="card" novalidate>
                  @for (one of form.inputs; track one.name) { <div hiveField [owner]="form.model.slug" [field]="one"></div> }
                  @if (!form.model.readonly) {
                    <div class="actions">
                      <button class="main" [disabled]="s.busy">Save</button>
                      @if (form.new) { <button name="_another" value="1" [disabled]="s.busy">Save and add another</button> }
                      @if (form.delete_url) { <a class="danger" [href]="form.delete_url">Delete</a> }
                    </div>
                  }
                </form>
              }
              @case ('delete') {
                @let doomed = view.doomed;
                <p class="crumb"><a [href]="doomed.list_url">{{ doomed.model.plural }}</a></p>
                <div class="head"><h1>{{ title() }}</h1></div>
                <hive-messages [now]="s" />
                <form method="post" data-do="delete" class="card">
                  <ul>@for (item of doomed.items; track item.id) { <li>{{ item.title }}</li> }</ul>
                  <p>{{ doomed.warning }}</p>
                  <div class="actions"><button class="danger" [disabled]="s.busy">Delete</button> <a [href]="doomed.list_url">Keep</a></div>
                </form>
              }
              @case ('plugins') {
                <hive-messages [now]="s" />
                <hive-plugins [store]="view.store" [busy]="s.busy" />
              }
              @case ('plugin') {
                <p class="crumb"><a [href]="admin.url + '/_plugins/'">Plugins</a></p>
                <hive-messages [now]="s" />
                <hive-plugin [plugin]="view.plugin" [busy]="s.busy" />
              }
              @case ('person') {
                <p class="crumb"><a [href]="admin.url + '/_plugins/'">Plugins</a></p>
                <div class="head"><h1>{{ title() }}</h1></div>
                <hive-messages [now]="s" />
                <hive-person [person]="view.person" [busy]="s.busy" />
              }
              @case ('own') {
                <div class="head"><h1>{{ title() }}</h1></div>
                <ng-container *ngComponentOutlet="screens()[view.cell.key] ?? null; inputs: { admin, cell: view.cell }" />
              }
              @case ('screen') {
                <div class="head"><h1>{{ title() }}</h1></div>
                <!-- Texts and tables that a plugin made on the server. -->
                @for (block of view.screen.blocks; track $index) {
                  @if (block.kind === 'text') { <p>{{ block.text }}</p> }
                  @else if (block.kind === 'page') { <iframe class="tool" [src]="trusted(block.url)" [title]="block.label"></iframe> }
                  @else if (!block.rows.length) { <p class="empty">{{ block.empty }}</p> }
                  @else { <div hiveTable [columns]="block.columns" [rows]="block.rows"></div> }
                }
              }
              @case ('account') {
                <div class="head"><h1>{{ title() }}</h1></div>
                <div class="card">
                  <p>You are logged in as <b>{{ me.user?.name }}</b>.</p>
                  @for (line of me.about ?? []; track line) { <p>{{ line }}</p> }
                  @if (me.can_log_out) { <form method="post" data-do="logout"><button>Log out</button></form> }
                </div>
              }
              @case ('problem') {
                <div class="head"><h1>{{ title() }}</h1></div>
                <p><a [href]="admin.url + '/'">Back to {{ me.title }}</a></p>
              }
            }
          }</main>
        </div>
      }
    </div>
  `,
})
export class HiveAdmin implements OnInit {
  /** Where the panel lives, the same as `Admin::at` on the server. */
  readonly url = input('/admin')
  readonly screens = input<OwnScreens>({})
  readonly fields = input<FieldEditors>({})

  admin!: Admin
  readonly now = signal<State>(new Admin().state)
  readonly title = computed(() => titleOf(this.now()))
  readonly menu = computed(() => menuOf(this.now()))
  readonly cellClass = cellClass
  readonly shortCount = shortCount
  readonly wayUrl = wayUrl
  private readonly root = viewChild.required<ElementRef<HTMLElement>>('root')
  private readonly destroyed = inject(DestroyRef)
  private readonly sanitizer = inject(DomSanitizer)
  private readonly pages = new Map<string, SafeResourceUrl>()

  constructor() {
    afterNextRender(() => { this.destroyed.onDestroy(this.admin.attach(this.root().nativeElement)) })
  }

  /** Only pages of plugins, and each time the same object, or the page would start again. */
  trusted(url: string): SafeResourceUrl {
    const own = url.startsWith(`${this.admin.url}/_tool/`) ? url : 'about:blank'
    let safe = this.pages.get(own)
    if (!safe) this.pages.set(own, safe = this.sanitizer.bypassSecurityTrustResourceUrl(own))
    return safe
  }

  ngOnInit() {
    this.admin = new Admin({ url: this.url(), own: (key) => key in this.screens() })
    this.destroyed.onDestroy(this.admin.subscribe(() => { this.now.set(this.admin.state) }))
  }
}
