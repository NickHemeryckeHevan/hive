// Another editor for one field: buttons instead of a list to choose from.
import type { FieldEditor } from 'hive-admin/react'

export const StatusEditor: FieldEditor = ({ field, value, change }) => (
  <div className="actions" role="group" aria-label={field.label}>
    {field.choices.map((choice) => (
      <button key={choice} type="button" className={choice === value ? 'main' : undefined}
        aria-pressed={choice === value} onClick={() => change(choice)}>{choice}</button>
    ))}
  </div>
)
