ALTER TABLE accounts
    ADD COLUMN username text,
    ADD COLUMN username_lower text,
    ADD COLUMN password_hash text,
    ADD COLUMN credential_epoch bigint NOT NULL DEFAULT 0,
    ADD COLUMN is_instance_owner boolean NOT NULL DEFAULT false;

CREATE UNIQUE INDEX accounts_username_lower_key
    ON accounts (username_lower)
    WHERE username_lower IS NOT NULL;

CREATE UNIQUE INDEX accounts_single_owner
    ON accounts ((is_instance_owner))
    WHERE is_instance_owner;

DROP TABLE IF EXISTS device_sessions;

CREATE TABLE sessions (
    id uuid PRIMARY KEY,
    account_id uuid NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    token_hash bytea NOT NULL UNIQUE,
    device_label text NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    revoked_at timestamptz
);

CREATE INDEX sessions_account_id_idx ON sessions (account_id);

CREATE TABLE signup_codes (
    id uuid PRIMARY KEY,
    code_hash bytea NOT NULL UNIQUE,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    used_at timestamptz
);

CREATE TABLE reset_codes (
    id uuid PRIMARY KEY,
    account_id uuid NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    code_hash bytea NOT NULL UNIQUE,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    used_at timestamptz
);

CREATE INDEX reset_codes_account_id_idx ON reset_codes (account_id);
