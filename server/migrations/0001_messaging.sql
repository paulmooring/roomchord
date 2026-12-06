CREATE TABLE accounts (
    id uuid PRIMARY KEY,
    display_name text NOT NULL CHECK (char_length(display_name) BETWEEN 1 AND 64)
);

CREATE TABLE device_sessions (
    id uuid PRIMARY KEY,
    account_id uuid NOT NULL REFERENCES accounts(id),
    token_hash bytea NOT NULL UNIQUE CHECK (octet_length(token_hash) = 32),
    expires_at timestamptz NOT NULL
);

CREATE TABLE communities (
    id uuid PRIMARY KEY,
    slug text NOT NULL UNIQUE
);

CREATE TABLE channels (
    id uuid PRIMARY KEY,
    community_id uuid NOT NULL REFERENCES communities(id),
    name text NOT NULL,
    UNIQUE (community_id, name)
);

CREATE TABLE channel_members (
    channel_id uuid NOT NULL REFERENCES channels(id),
    account_id uuid NOT NULL REFERENCES accounts(id),
    PRIMARY KEY (channel_id, account_id)
);

CREATE TABLE message_sequences (
    channel_id uuid PRIMARY KEY,
    last_sequence bigint NOT NULL CHECK (last_sequence >= 0)
);

CREATE TABLE messages (
    id uuid PRIMARY KEY,
    channel_id uuid NOT NULL,
    sequence bigint NOT NULL CHECK (sequence > 0),
    account_id uuid NOT NULL,
    request_id uuid NOT NULL,
    author text NOT NULL,
    body text NOT NULL CHECK (octet_length(body) BETWEEN 1 AND 4096),
    UNIQUE (channel_id, sequence),
    UNIQUE (channel_id, account_id, request_id)
);
