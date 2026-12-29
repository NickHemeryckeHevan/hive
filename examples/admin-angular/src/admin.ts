import { Component } from '@angular/core'
import { bootstrapApplication } from '@angular/platform-browser'
import { HiveAdmin } from './hive-admin/angular'
import { StatusEditor } from './status-editor'
import { StockReport } from './stock-report'

@Component({
  selector: 'app-admin',
  imports: [HiveAdmin],
  template: '<hive-admin [screens]="screens" [fields]="fields" />',
})
class App {
  readonly screens = { report: StockReport }
  readonly fields = { 'orders.status': StatusEditor }
}

bootstrapApplication(App).catch((err: unknown) => console.error(err))
