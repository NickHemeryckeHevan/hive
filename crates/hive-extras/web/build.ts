// Makes form.js, which Hive sends to browsers, out of form.ts. Only the types are taken out.
// `node build.ts --check` says whether it is up to date.
import { readFileSync, writeFileSync } from 'node:fs'
import { stripTypeScriptTypes } from 'node:module'

const ts = readFileSync(new URL('form.ts', import.meta.url), 'utf8')
const lines = stripTypeScriptTypes(ts).split('\n').map((line) => line.trimEnd())
const js = `// Made from form.ts by build.ts; change that one.\n${lines.join('\n').replace(/\n{3,}/g, '\n\n').trim()}\n\nconnectAll()\n`
const file = new URL('form.js', import.meta.url)
if (process.argv.includes('--check')) {
  if (readFileSync(file, 'utf8') !== js) {
    console.error('form.js is out of date: run `node build.ts`')
    process.exit(1)
  }
} else {
  writeFileSync(file, js)
}
