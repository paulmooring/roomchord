CREATE SEQUENCE entity_version_seq AS bigint CACHE 1;

ALTER TABLE accounts ADD COLUMN version bigint NOT NULL DEFAULT nextval('entity_version_seq'),
    ADD COLUMN deleted_at timestamptz;
ALTER TABLE communities ADD COLUMN version bigint NOT NULL DEFAULT nextval('entity_version_seq'),
    ADD COLUMN deleted_at timestamptz;
ALTER TABLE channels ADD COLUMN version bigint NOT NULL DEFAULT nextval('entity_version_seq'),
    ADD COLUMN deleted_at timestamptz;
ALTER TABLE channel_members ADD COLUMN version bigint NOT NULL DEFAULT nextval('entity_version_seq'),
    ADD COLUMN deleted_at timestamptz;

-- BEFORE UPDATE runs on the locked row, including the update arm of an upsert.
CREATE FUNCTION bump_entity_version() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    NEW.version := nextval('entity_version_seq');
    RETURN NEW;
END;
$$;

CREATE TRIGGER accounts_version BEFORE UPDATE OF display_name, username, is_instance_owner, deleted_at ON accounts
    FOR EACH ROW EXECUTE FUNCTION bump_entity_version();
CREATE TRIGGER communities_version BEFORE UPDATE ON communities
    FOR EACH ROW EXECUTE FUNCTION bump_entity_version();
CREATE TRIGGER channels_version BEFORE UPDATE ON channels
    FOR EACH ROW EXECUTE FUNCTION bump_entity_version();
CREATE TRIGGER channel_members_version BEFORE UPDATE ON channel_members
    FOR EACH ROW EXECUTE FUNCTION bump_entity_version();
