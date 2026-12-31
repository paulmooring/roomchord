CREATE TABLE categories (
    id uuid PRIMARY KEY,
    community_id uuid NOT NULL REFERENCES communities(id),
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 64),
    position integer NOT NULL DEFAULT 0,
    access_mode text NOT NULL DEFAULT 'community' CHECK (access_mode IN ('community', 'scoped')),
    version bigint NOT NULL DEFAULT nextval('entity_version_seq'),
    deleted_at timestamptz,
    UNIQUE (community_id, id)
);
CREATE UNIQUE INDEX categories_active_name ON categories (community_id, lower(name)) WHERE deleted_at IS NULL;
CREATE INDEX categories_community_idx ON categories (community_id);
CREATE TRIGGER categories_version BEFORE UPDATE ON categories FOR EACH ROW EXECUTE FUNCTION bump_entity_version();

CREATE TABLE conversations (
    id uuid PRIMARY KEY,
    kind text NOT NULL CHECK (kind IN ('channel', 'dm', 'group_dm', 'thread')),
    community_id uuid REFERENCES communities(id),
    category_id uuid,
    parent_id uuid REFERENCES conversations(id),
    parent_message_id uuid,
    name text CHECK (char_length(name) BETWEEN 1 AND 64),
    position integer NOT NULL DEFAULT 0,
    access_mode text NOT NULL DEFAULT 'community' CHECK (access_mode IN ('community', 'scoped')),
    created_by_account_id uuid REFERENCES accounts(id),
    dm_pair_a uuid,
    dm_pair_b uuid,
    archived_at timestamptz,
    version bigint NOT NULL DEFAULT nextval('entity_version_seq'),
    deleted_at timestamptz,
    UNIQUE (community_id, id),
    FOREIGN KEY (community_id, category_id) REFERENCES categories(community_id, id) ON DELETE SET NULL (category_id),
    CHECK (kind = 'thread' OR (community_id IS NOT NULL) = (kind = 'channel')),
    CHECK (category_id IS NULL OR kind = 'channel'),
    CHECK ((parent_id IS NOT NULL) = (kind = 'thread')),
    CHECK ((parent_message_id IS NOT NULL) = (kind = 'thread')),
    CHECK (kind NOT IN ('channel', 'thread') OR name IS NOT NULL),
    CHECK (kind <> 'dm' OR name IS NULL),
    CHECK ((dm_pair_a IS NOT NULL) = (kind = 'dm')),
    CHECK ((dm_pair_b IS NOT NULL) = (kind = 'dm')),
    CHECK (dm_pair_a < dm_pair_b)
);
CREATE UNIQUE INDEX conversations_active_channel_name ON conversations (community_id, lower(name)) WHERE kind = 'channel' AND deleted_at IS NULL;
CREATE UNIQUE INDEX conversations_active_dm_pair ON conversations (dm_pair_a, dm_pair_b) WHERE kind = 'dm' AND deleted_at IS NULL;
CREATE UNIQUE INDEX conversations_active_thread_message ON conversations (parent_message_id) WHERE parent_message_id IS NOT NULL AND deleted_at IS NULL;
CREATE INDEX conversations_community_idx ON conversations (community_id);
CREATE INDEX conversations_parent_idx ON conversations (parent_id);
CREATE TRIGGER conversations_version BEFORE UPDATE ON conversations FOR EACH ROW EXECUTE FUNCTION bump_entity_version();

CREATE FUNCTION validate_conversation() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'UPDATE' THEN
        IF ROW(NEW.id, NEW.kind, NEW.community_id, NEW.parent_id, NEW.parent_message_id,
               NEW.created_by_account_id, NEW.dm_pair_a, NEW.dm_pair_b)
           IS DISTINCT FROM ROW(OLD.id, OLD.kind, OLD.community_id, OLD.parent_id, OLD.parent_message_id,
               OLD.created_by_account_id, OLD.dm_pair_a, OLD.dm_pair_b) THEN
            RAISE EXCEPTION 'immutable conversation columns' USING ERRCODE = '23514';
        END IF;
    END IF;
    IF NEW.kind = 'thread' AND NOT EXISTS (
        SELECT 1 FROM conversations p WHERE p.id = NEW.parent_id AND p.kind <> 'thread'
            AND p.community_id IS NOT DISTINCT FROM NEW.community_id
    ) THEN
        RAISE EXCEPTION 'invalid thread parent' USING ERRCODE = '23514';
    END IF;
    IF NEW.category_id IS NOT NULL AND (TG_OP = 'INSERT' OR NEW.category_id IS DISTINCT FROM OLD.category_id) THEN
        IF NOT EXISTS (SELECT 1 FROM categories WHERE id = NEW.category_id AND community_id = NEW.community_id AND deleted_at IS NULL) THEN
            RAISE EXCEPTION 'invalid category' USING ERRCODE = '23503';
        END IF;
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER conversations_validate BEFORE INSERT OR UPDATE ON conversations FOR EACH ROW EXECUTE FUNCTION validate_conversation();

CREATE TABLE conversation_participants (
    conversation_id uuid NOT NULL REFERENCES conversations(id),
    account_id uuid NOT NULL REFERENCES accounts(id),
    joined_at timestamptz NOT NULL DEFAULT now(),
    version bigint NOT NULL DEFAULT nextval('entity_version_seq'),
    deleted_at timestamptz,
    PRIMARY KEY (conversation_id, account_id)
);
CREATE INDEX conversation_participants_account_idx ON conversation_participants (account_id);
CREATE TRIGGER conversation_participants_version BEFORE UPDATE ON conversation_participants FOR EACH ROW EXECUTE FUNCTION bump_entity_version();
CREATE FUNCTION validate_conversation_participant() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM conversations WHERE id = NEW.conversation_id AND kind IN ('dm', 'group_dm')) THEN
        RAISE EXCEPTION 'invalid participant conversation' USING ERRCODE = '23514';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER conversation_participants_validate BEFORE INSERT OR UPDATE ON conversation_participants FOR EACH ROW EXECUTE FUNCTION validate_conversation_participant();

INSERT INTO conversations (id, kind, community_id, name, position, access_mode, version, deleted_at)
SELECT id, 'channel', community_id, name, 0, access_mode, version, deleted_at FROM channels;

DROP VIEW IF EXISTS public_channel_members;
DROP TABLE channels;

CREATE OR REPLACE FUNCTION validate_role_scope() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF (NEW.scope_type = 'channel' AND NOT EXISTS (
        SELECT 1 FROM conversations WHERE id = NEW.scope_id AND kind = 'channel' AND community_id = NEW.community_id
    )) OR (NEW.scope_type = 'category' AND NOT EXISTS (
        SELECT 1 FROM categories WHERE id = NEW.scope_id AND community_id = NEW.community_id
    )) THEN
        RAISE EXCEPTION 'invalid role scope target' USING ERRCODE = '23503';
    END IF;
    RETURN NEW;
END;
$$;

ALTER TABLE message_sequences RENAME COLUMN channel_id TO conversation_id;
ALTER TABLE messages RENAME COLUMN channel_id TO conversation_id;
ALTER TABLE messages RENAME CONSTRAINT messages_channel_id_sequence_key TO messages_conversation_id_sequence_key;
ALTER TABLE messages DROP CONSTRAINT messages_channel_id_account_id_request_id_key,
    DROP COLUMN request_id,
    DROP COLUMN author,
    DROP CONSTRAINT messages_body_check,
    ALTER COLUMN body DROP NOT NULL,
    ADD COLUMN version bigint NOT NULL DEFAULT nextval('entity_version_seq'),
    ADD COLUMN edited_at timestamptz,
    ADD COLUMN deleted_at timestamptz,
    ADD CONSTRAINT messages_body_state_check CHECK (
       (deleted_at IS NULL AND body IS NOT NULL AND octet_length(body) BETWEEN 1 AND 4096)
       OR (deleted_at IS NOT NULL AND body IS NULL)
    );
CREATE TRIGGER messages_version BEFORE UPDATE OF body, edited_at, deleted_at ON messages
    FOR EACH ROW EXECUTE FUNCTION bump_entity_version();
