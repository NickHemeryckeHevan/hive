-- A second step.
CREATE TABLE notes (
  id INTEGER PRIMARY KEY,
  person INTEGER NOT NULL REFERENCES people (id),
  text TEXT NOT NULL
);
