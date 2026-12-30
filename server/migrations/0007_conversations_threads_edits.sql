CREATE TABLE categories (
    id uuid PRIMARY KEY,
    community_id uuid NOT NULL,
    name text NOT NULL,
    position bigint NOT NULL DEFAULT 0,
    access_mode text NOT NULL DEFAULT 'open',
    version bigint NOT NULL DEFAULT 1,
    deleted_at timestamptz
);

CREATE TABLE conversations (
    id uuid PRIMARY KEY,
    kind text NOT NULL CHECK (kind IN ('channel', 'dm', 'group_dm', 'thread')),
    community_id uuid,
    category_id uuid,
    parent_id uuid,
    parent_message_id uuid,
    name text,
    position bigint NOT NULL DEFAULT 0,
    access_mode text NOT NULL DEFAULT 'open',
    created_by_account_id uuid,
    dm_pair_a uuid,
    dm_pair_b uuid,
    archived_at timestamptz,
    version bigint NOT NULL DEFAULT 1,
    deleted_at timestamptz
);

CREATE TABLE conversation_participants (
    conversation_id uuid NOT NULL,
    account_id uuid NOT NULL,
    joined_at timestamptz NOT NULL DEFAULT now(),
    version bigint NOT NULL DEFAULT 1,
    deleted_at timestamptz,
    PRIMARY KEY (conversation_id, account_id)
);

ALTER TABLE message_sequences RENAME COLUMN channel_id TO conversation_id;
ALTER TABLE messages RENAME COLUMN channel_id TO conversation_id;

ALTER TABLE messages ADD COLUMN version bigint NOT NULL DEFAULT 1;
ALTER TABLE messages ADD COLUMN edited_at timestamptz;
ALTER TABLE messages ADD COLUMN deleted_at timestamptz;
ALTER TABLE messages ALTER COLUMN body DROP NOT NULL;

ALTER TABLE messages DROP COLUMN request_id;
ALTER TABLE messages DROP COLUMN author;

INSERT INTO conversations (id, kind, community_id, name, position, access_mode, created_by_account_id, version)
SELECT id, 'channel', community_id, name, 0, 'open', NULL, 1 FROM channels;
