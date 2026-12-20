DROP INDEX passkeys_by_owner;
ALTER TABLE passkeys RENAME TO legacy_passkeys;
CREATE TABLE passkeys (
    id BLOB PRIMARY KEY,
    user_id BLOB REFERENCES users(id),
    version INTEGER NOT NULL CHECK (version > 0),
    state BLOB,
    name TEXT CHECK (length(CAST(name AS BLOB)) BETWEEN 1 AND 128),
    created_at INTEGER,
    last_used_at INTEGER CHECK (last_used_at IS NULL OR (created_at IS NOT NULL AND last_used_at >= created_at)),
    CHECK ((user_id IS NULL AND state IS NULL AND name IS NULL AND created_at IS NULL)
        OR (user_id IS NOT NULL AND state IS NOT NULL AND name IS NOT NULL AND created_at IS NOT NULL))
) STRICT, WITHOUT ROWID;

-- Schema 1 had an opaque storage port, but no WebAuthn issuer or verifier
-- encoding. Keep its rows verbatim in legacy_passkeys so owner, opaque state,
-- version and empty identifiers survive. The replacement table carries only
-- identifier and version fences, so legacy blobs never authenticate and a
-- reused identifier does not restart its version.
INSERT INTO passkeys (id, version) SELECT id, version FROM legacy_passkeys;
CREATE INDEX passkeys_by_owner ON passkeys(user_id, id) WHERE user_id IS NOT NULL;

-- Old receipts have no trustworthy expiry and remain reserved.
ALTER TABLE spent_passkey_challenges ADD COLUMN expires_at INTEGER;
CREATE INDEX spent_by_expiry ON spent_passkey_challenges(expires_at)
    WHERE expires_at IS NOT NULL;
CREATE TABLE passkey_replay_floor (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    expired_through INTEGER NOT NULL
) STRICT;
