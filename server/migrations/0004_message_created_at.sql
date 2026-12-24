-- Legacy messages have no recorded creation time. Use the migration time
-- as their fallback; all subsequent inserts receive their transaction time.
ALTER TABLE messages ADD COLUMN created_at timestamptz NOT NULL DEFAULT now();
