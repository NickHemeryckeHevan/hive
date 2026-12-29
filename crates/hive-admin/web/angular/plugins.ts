import { Component, computed, inject, input } from '@angular/core'
import { DomSanitizer } from '@angular/platform-browser'
import { jobLine } from '../core'
import type { Person, Plugin, Store } from '../core'
import { Field } from './field'
import { DataTable, Icon } from './parts'

/** The name and the switch, what it does, what to know about it, and how it is. */
@Component({
  selector: 'hive-plugin-about',
  imports: [Icon],
  host: { class: 'as-is' },
  template: `
    @let p = plugin();
    <div class="plugin-head">
      <span class="chip"><svg [hiveIcon]="p.icon"></svg></span>
      @if (heading() === 'h1') { <h1 [id]="'p-' + p.key">{{ p.name }}</h1> } @else { <h2 [id]="'p-' + p.key">{{ p.name }}</h2> }
      <form method="post" data-do="switch" [attr.data-key]="p.key">
        <button class="switch" role="switch" name="on" [value]="!p.on" [attr.aria-checked]="p.on" [attr.aria-labelledby]="'p-' + p.key" [disabled]="busy()"></button>
      </form>
    </div>
    <p>{{ p.about }}</p>
    @if (p.needs.length) { <ul class="needs">@for (need of p.needs; track need) { <li>{{ need }}</li> }</ul> }
    @if (p.missing) { <p class="note" [class.bad]="p.on">{{ p.missing }}</p> }
    @if (p.warning) { <p class="note bad">{{ p.warning }}</p> }
  `,
})
export class PluginAbout {
  readonly plugin = input.required<Plugin>()
  readonly busy = input.required<boolean>()
  readonly heading = input.required<'h1' | 'h2'>()
}

@Component({
  selector: 'hive-plugins',
  imports: [DataTable, PluginAbout],
  template: `
    @let s = store();
    <div class="head"><h1>Plugins</h1>@if (s.person_url) { <a class="button" [href]="s.person_url">Find a person</a> }</div>
    @for (group of s.groups; track group.name) {
      <section>
        <h2 class="group">{{ group.name }}</h2>
        <ul class="plugins">
          @for (plugin of group.plugins; track plugin.key) {
            <li class="card plugin" [class.is-on]="plugin.on">
              <hive-plugin-about heading="h2" [plugin]="plugin" [busy]="busy()" />
              <div class="links">
                <a [href]="plugin.url">{{ plugin.inputs.length ? 'Settings' : 'More' }}</a>
                @if (plugin.screen_url) { <a [href]="plugin.screen_url">Open</a> }
              </div>
            </li>
          }
        </ul>
      </section>
    } @empty {
      <p class="empty">There are no plugins in this app yet. Add one in the code: <code>Admin::new().plugin(Redirects::new())</code></p>
    }
    @if (s.log.length) {
      <h2 class="group">Last changes</h2>
      <div hiveTable [columns]="['When', 'Who', 'What']" [rows]="lines()"></div>
    }
  `,
})
export class Plugins {
  readonly store = input.required<Store>()
  readonly busy = input.required<boolean>()
  readonly lines = () => this.store().log.map((line) => [line.when, line.who, line.what])
}

@Component({
  selector: 'hive-plugin',
  imports: [Field, PluginAbout],
  template: `
    @let p = plugin();
    <div class="card plugin" [class.is-on]="p.on">
      <hive-plugin-about heading="h1" [plugin]="p" [busy]="busy()" />
      @if (p.screen_url || p.can_try) {
        <div class="links">
          @if (p.screen_url) { <a [href]="p.screen_url">Open</a> }
          @if (p.can_try) { <form method="post" data-do="try" [attr.data-key]="p.key"><button [disabled]="busy()">Try it</button></form> }
        </div>
      }
    </div>
    @if (p.inputs.length) {
      <form method="post" data-do="settings" [attr.data-key]="p.key" class="card" novalidate>
        @for (one of p.inputs; track one.name) { <div hiveField [owner]="p.key" [field]="one"></div> }
        <div class="actions"><button class="main" [disabled]="busy()">Save</button></div>
      </form>
    }
    @if (p.jobs.length) { <h2 class="group">Work in the background</h2> }
    @for (job of p.jobs; track job.key) {
      <div class="card row">
        <div><b>{{ job.label }}</b>, {{ job.every }}<p class="note" [class.bad]="!job.ok">{{ jobLine(job) }}</p></div>
        <form method="post" data-do="run" [attr.data-key]="p.key"><button name="job" [value]="job.key" [disabled]="busy()">Run now</button></form>
      </div>
    }
    @if (p.versions.length) { <h2 class="group">Earlier settings</h2> }
    @for (version of p.versions; track version.id) {
      <div class="card row">
        <div>Until {{ version.when }}, changed by {{ version.who }}<p class="note">Differs in: {{ version.changes }}</p></div>
        <form method="post" data-do="put-back" [attr.data-key]="p.key"><button name="version" [value]="version.id" [disabled]="busy()">Put back</button></form>
      </div>
    }
  `,
})
export class PluginPage {
  readonly plugin = input.required<Plugin>()
  readonly busy = input.required<boolean>()
  readonly jobLine = jobLine
}

/** What plugins keep about someone. */
@Component({
  selector: 'hive-person',
  template: `
    <p>See, download or erase what plugins keep about someone. Your own lists are not part of this.</p>
    <form method="post" data-do="find" class="tools"><div class="search">
      <input type="email" name="email" [value]="person()?.email ?? ''" aria-label="Email address" placeholder="Email address" required>
      <button [disabled]="busy()">Find</button>
    </div></form>
    @if (person(); as found) {
      @if (found.failed.length) { <p class="problem" role="alert">No answer from: {{ found.failed.join(', ') }}. There can be more than is shown here.</p> }
      @for (one of found.found; track $index) {
        <div class="card">
          <h2>{{ one.plugin }}: {{ one.what }}</h2>
          <dl class="facts">@for (line of one.lines; track line[0]) { <dt>{{ line[0] }}</dt><dd>{{ line[1] }}</dd> }</dl>
        </div>
      } @empty {
        <p class="empty">Nothing found. Asked: {{ found.asked.join(', ') }}.</p>
      }
      @if (found.export_url) {
        <form method="post" data-do="erase" class="card">
          <input type="hidden" name="email" [value]="found.email">
          <label class="check"><input type="checkbox" required> Erase all of this. It can't be undone.</label>
          <div class="actions"><button class="danger" [disabled]="busy()">Erase</button> <a class="button" [attr.href]="download()" download="person.json">Download</a></div>
        </form>
      }
    }
  `,
})
export class FindPerson {
  readonly person = input.required<Person | null>()
  readonly busy = input.required<boolean>()
  private readonly sanitizer = inject(DomSanitizer)
  /** Angular doesn't trust `data:` links. This one is made by the server, and only downloads. */
  readonly download = computed(() => {
    const url = this.person()?.export_url
    return url?.startsWith('data:application/json') ? this.sanitizer.bypassSecurityTrustUrl(url) : null
  })
}
