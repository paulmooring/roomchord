ALTER TABLE communities ADD COLUMN name text NOT NULL DEFAULT 'Home' CHECK (char_length(name) BETWEEN 1 AND 64),
    ADD COLUMN owner_account_id uuid REFERENCES accounts(id),
    ADD COLUMN approval_required boolean NOT NULL DEFAULT true;
ALTER TABLE channels ADD COLUMN access_mode text NOT NULL DEFAULT 'community' CHECK (access_mode IN ('community', 'scoped'));

CREATE TABLE roles (
    id uuid PRIMARY KEY,
    community_id uuid NOT NULL REFERENCES communities(id),
    system_kind text CHECK (system_kind IN ('owner', 'mod', 'user')),
    name text NOT NULL CHECK (char_length(name) BETWEEN 1 AND 64),
    permissions bigint NOT NULL CHECK (permissions BETWEEN 0 AND 511),
    version bigint NOT NULL DEFAULT nextval('entity_version_seq'),
    deleted_at timestamptz,
    UNIQUE (community_id, id)
);
CREATE UNIQUE INDEX roles_system_kind ON roles (community_id, system_kind)
    WHERE system_kind IS NOT NULL AND deleted_at IS NULL;

CREATE TABLE role_scopes (
    id uuid PRIMARY KEY,
    community_id uuid NOT NULL REFERENCES communities(id),
    role_id uuid NOT NULL,
    scope_type text NOT NULL CHECK (scope_type IN ('category', 'channel')),
    scope_id uuid NOT NULL,
    permissions bigint NOT NULL CHECK (permissions BETWEEN 0 AND 511),
    version bigint NOT NULL DEFAULT nextval('entity_version_seq'),
    deleted_at timestamptz,
    UNIQUE (role_id, scope_type, scope_id),
    FOREIGN KEY (community_id, role_id) REFERENCES roles(community_id, id)
);
CREATE TABLE community_members (
    community_id uuid NOT NULL REFERENCES communities(id),
    account_id uuid NOT NULL REFERENCES accounts(id),
    joined_at timestamptz NOT NULL DEFAULT now(),
    version bigint NOT NULL DEFAULT nextval('entity_version_seq'),
    deleted_at timestamptz,
    PRIMARY KEY (community_id, account_id)
);
CREATE TABLE member_roles (
    community_id uuid NOT NULL,
    account_id uuid NOT NULL,
    role_id uuid NOT NULL,
    PRIMARY KEY (community_id, account_id, role_id),
    FOREIGN KEY (community_id, account_id) REFERENCES community_members(community_id, account_id) ON DELETE CASCADE,
    FOREIGN KEY (community_id, role_id) REFERENCES roles(community_id, id)
);
CREATE TABLE invitations (
    id uuid PRIMARY KEY,
    community_id uuid NOT NULL REFERENCES communities(id),
    created_by_account_id uuid NOT NULL REFERENCES accounts(id),
    kind text NOT NULL CHECK (kind IN ('link', 'direct')),
    target_account_id uuid REFERENCES accounts(id),
    token_hash bytea UNIQUE CHECK (octet_length(token_hash) = 32),
    max_uses integer CHECK (max_uses > 0),
    uses_count integer NOT NULL DEFAULT 0 CHECK (uses_count >= 0 AND (max_uses IS NULL OR uses_count <= max_uses)),
    expires_at timestamptz,
    created_at timestamptz NOT NULL DEFAULT now(),
    revoked_at timestamptz,
    UNIQUE (community_id, id),
    CHECK ((kind = 'link' AND target_account_id IS NULL AND token_hash IS NOT NULL)
        OR (kind = 'direct' AND target_account_id IS NOT NULL AND token_hash IS NULL AND max_uses IS NOT NULL AND max_uses = 1))
);
CREATE TABLE join_requests (
    id uuid PRIMARY KEY,
    community_id uuid NOT NULL REFERENCES communities(id),
    account_id uuid NOT NULL REFERENCES accounts(id),
    invitation_id uuid NOT NULL,
    status text NOT NULL CHECK (status IN ('pending', 'approved', 'rejected')),
    reviewed_by_account_id uuid REFERENCES accounts(id),
    created_at timestamptz NOT NULL DEFAULT now(),
    reviewed_at timestamptz,
    version bigint NOT NULL DEFAULT nextval('entity_version_seq'),
    deleted_at timestamptz,
    FOREIGN KEY (community_id, invitation_id) REFERENCES invitations(community_id, id)
);
CREATE UNIQUE INDEX join_requests_pending ON join_requests (community_id, account_id)
    WHERE status = 'pending' AND deleted_at IS NULL;

CREATE TRIGGER roles_version BEFORE UPDATE ON roles FOR EACH ROW EXECUTE FUNCTION bump_entity_version();
CREATE TRIGGER role_scopes_version BEFORE UPDATE ON role_scopes FOR EACH ROW EXECUTE FUNCTION bump_entity_version();
CREATE TRIGGER community_members_version BEFORE UPDATE ON community_members FOR EACH ROW EXECUTE FUNCTION bump_entity_version();
CREATE TRIGGER join_requests_version BEFORE UPDATE ON join_requests FOR EACH ROW EXECUTE FUNCTION bump_entity_version();

-- The application supplies UUIDv7 values on this connection before upgrading.
-- Fresh databases have no legacy entities and need no handoff.
CREATE TEMP TABLE IF NOT EXISTS community_upgrade (
    community_id uuid PRIMARY KEY, owner_id uuid NOT NULL, general_id uuid NOT NULL,
    owner_role uuid NOT NULL, mod_role uuid NOT NULL, user_role uuid NOT NULL,
    recovery_username text
);
DO $$
BEGIN
    IF NOT EXISTS (SELECT 1 FROM community_upgrade) AND
       (EXISTS (SELECT 1 FROM accounts) OR EXISTS (SELECT 1 FROM communities)) THEN
        RAISE EXCEPTION 'legacy upgrade requires application-generated UUID handoff';
    END IF;
END;
$$;
UPDATE accounts SET is_instance_owner = false
    WHERE is_instance_owner AND deleted_at IS NOT NULL AND EXISTS (SELECT 1 FROM community_upgrade);
INSERT INTO accounts (id, display_name, username, username_lower, is_instance_owner)
SELECT DISTINCT owner_id, 'Recovery owner', recovery_username, recovery_username, true
FROM community_upgrade WHERE recovery_username IS NOT NULL;
INSERT INTO communities (id, slug, owner_account_id)
SELECT community_id, 'local', owner_id FROM community_upgrade
WHERE NOT EXISTS (SELECT 1 FROM communities WHERE id = community_id);
UPDATE communities g SET owner_account_id = u.owner_id FROM community_upgrade u WHERE g.id = u.community_id;
ALTER TABLE communities ALTER COLUMN owner_account_id SET NOT NULL;
ALTER TABLE communities ALTER COLUMN name DROP DEFAULT;
INSERT INTO channels (id, community_id, name)
SELECT general_id, community_id, 'general' FROM community_upgrade u
WHERE NOT EXISTS (SELECT 1 FROM channels c WHERE c.community_id = u.community_id AND c.name = 'general');
UPDATE channels SET access_mode = 'scoped' WHERE name <> 'general';
INSERT INTO roles (id, community_id, system_kind, name, permissions)
SELECT owner_role, community_id, 'owner', 'Owner', 511 FROM community_upgrade
UNION ALL SELECT mod_role, community_id, 'mod', 'Mod', 508 FROM community_upgrade
UNION ALL SELECT user_role, community_id, 'user', 'User', 392 FROM community_upgrade;
-- Legacy join timestamps were never recorded. joined_at is the migration time.
INSERT INTO community_members (community_id, account_id)
SELECT DISTINCT c.community_id, m.account_id
FROM channel_members m JOIN channels c ON c.id = m.channel_id
JOIN accounts a ON a.id = m.account_id JOIN communities g ON g.id = c.community_id
WHERE m.deleted_at IS NULL AND a.deleted_at IS NULL AND c.deleted_at IS NULL AND g.deleted_at IS NULL
AND c.name = 'general'
UNION SELECT community_id, owner_id FROM community_upgrade;
INSERT INTO member_roles (community_id, account_id, role_id)
SELECT m.community_id, m.account_id, u.user_role FROM community_members m JOIN community_upgrade u USING (community_id)
UNION ALL SELECT community_id, owner_id, owner_role FROM community_upgrade;
-- Restore an abandoned initial community/channel for the new owner only.
-- Legacy access was captured above before clearing any tombstones.
UPDATE communities SET deleted_at = NULL WHERE slug = 'local' AND deleted_at IS NOT NULL;
UPDATE channels SET deleted_at = NULL WHERE name = 'general' AND deleted_at IS NOT NULL
    AND community_id IN (SELECT id FROM communities WHERE slug = 'local');
DROP TABLE channel_members;
DROP TABLE community_upgrade;

-- Slice 1 retains the existing public general-channel projection.
CREATE VIEW public_channel_members AS
SELECT c.id AS channel_id, m.community_id, m.account_id, m.version, m.deleted_at
FROM community_members m JOIN channels c USING (community_id)
JOIN communities g ON g.id = m.community_id
WHERE c.access_mode = 'community' AND c.deleted_at IS NULL AND g.deleted_at IS NULL;

-- Assignment rows are part of the versioned membership entity.
CREATE FUNCTION version_member_roles() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF TG_OP = 'DELETE' THEN
        UPDATE community_members SET version = version WHERE community_id = OLD.community_id AND account_id = OLD.account_id;
        RETURN OLD;
    END IF;
    IF TG_OP = 'UPDATE' AND (OLD.community_id, OLD.account_id) <> (NEW.community_id, NEW.account_id) THEN
        UPDATE community_members SET version = version WHERE community_id = OLD.community_id AND account_id = OLD.account_id;
    END IF;
    UPDATE community_members SET version = version WHERE community_id = NEW.community_id AND account_id = NEW.account_id;
    RETURN NEW;
END;
$$;
CREATE TRIGGER member_roles_version AFTER INSERT OR UPDATE OR DELETE ON member_roles
    FOR EACH ROW EXECUTE FUNCTION version_member_roles();

-- Every new member receives the system User role.
CREATE FUNCTION assign_user_role() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    INSERT INTO member_roles (community_id, account_id, role_id)
    SELECT NEW.community_id, NEW.account_id, id FROM roles
    WHERE community_id = NEW.community_id AND system_kind = 'user' AND deleted_at IS NULL
    ON CONFLICT DO NOTHING;
    RETURN NEW;
END;
$$;
CREATE TRIGGER community_members_user AFTER INSERT ON community_members
    FOR EACH ROW EXECUTE FUNCTION assign_user_role();

CREATE FUNCTION validate_role_scope() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    IF NEW.scope_type = 'channel' AND NOT EXISTS (
        SELECT 1 FROM channels WHERE id = NEW.scope_id AND community_id = NEW.community_id
    ) THEN
        RAISE EXCEPTION 'channel scope belongs to another community or does not exist' USING ERRCODE = '23503';
    END IF;
    RETURN NEW;
END;
$$;
CREATE TRIGGER role_scopes_target BEFORE INSERT OR UPDATE ON role_scopes
    FOR EACH ROW EXECUTE FUNCTION validate_role_scope();
