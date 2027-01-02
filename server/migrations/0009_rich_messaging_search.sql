CREATE INDEX messages_search_body ON messages USING gin (to_tsvector('simple', body)) WHERE deleted_at IS NULL;
ALTER TABLE messages ADD COLUMN reactions jsonb NOT NULL DEFAULT '{}'::jsonb,
    ADD COLUMN pinned boolean NOT NULL DEFAULT false;
DROP TRIGGER messages_version ON messages;
CREATE TRIGGER messages_version BEFORE UPDATE OF body, edited_at, deleted_at, reactions, pinned ON messages
    FOR EACH ROW EXECUTE FUNCTION bump_entity_version();
CREATE INDEX messages_pins ON messages (conversation_id, sequence DESC) WHERE pinned AND deleted_at IS NULL;
ALTER TABLE conversations ADD COLUMN description text NOT NULL DEFAULT '' CHECK (char_length(description) <= 512);
CREATE TABLE message_mentions (
    message_id uuid NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    account_id uuid NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    active boolean NOT NULL DEFAULT true,
    PRIMARY KEY(message_id,account_id)
);
