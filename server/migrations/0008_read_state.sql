CREATE TABLE read_states (
    account_id uuid NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
    conversation_id uuid NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    read_seq bigint NOT NULL CHECK (read_seq >= 0),
    version bigint NOT NULL DEFAULT nextval('entity_version_seq'),
    PRIMARY KEY (account_id, conversation_id)
);
CREATE INDEX read_states_conversation_idx ON read_states (conversation_id);
