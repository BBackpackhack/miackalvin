-- Which revision of each built-in catalogue (seed.rs) this instance has. When
-- the server ships a newer revision it replaces its own built-in items (pack
-- 'Built-in'); admin-added items are never touched.
CREATE TABLE builtin_versions (
    kind    TEXT PRIMARY KEY,
    version INTEGER NOT NULL
);
