import { Component } from '@angular/core'
import { bootstrapApplication } from '@angular/platform-browser'
import { HiveAdmin } from './hive-admin/angular'

// Your own screens by key of their cell, and your own editors by field ('orders.status').
@Component({
  selector: 'app-admin',
  imports: [HiveAdmin],
  template: '<hive-admin url="%url%" [screens]="{}" [fields]="{}" />',
})
class App {}

bootstrapApplication(App).catch((err: unknown) => console.error(err))
