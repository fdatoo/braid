CREATE TABLE schema_migrations (
    version INTEGER PRIMARY KEY CHECK (version > 0),
    applied_at INTEGER NOT NULL
) STRICT;

CREATE TABLE users (
    id BLOB PRIMARY KEY CHECK (length(id) = 16),
    username TEXT NOT NULL,
    email TEXT,
    admin INTEGER NOT NULL CHECK (admin IN (0, 1)),
    disabled INTEGER NOT NULL DEFAULT 0 CHECK (disabled IN (0, 1)),
    auth_version INTEGER NOT NULL DEFAULT 1 CHECK (auth_version > 0)
) STRICT, WITHOUT ROWID;

CREATE TABLE login_keys (
    login TEXT PRIMARY KEY,
    user_id BLOB NOT NULL REFERENCES users(id)
) STRICT, WITHOUT ROWID;

CREATE TABLE credentials (
    user_id BLOB PRIMARY KEY REFERENCES users(id),
    password_phc TEXT NOT NULL,
    totp_secret BLOB,
    totp_step BLOB CHECK (length(totp_step) = 8),
    CHECK ((totp_secret IS NULL) = (totp_step IS NULL))
) STRICT, WITHOUT ROWID;

CREATE TABLE recovery_codes (
    user_id BLOB NOT NULL REFERENCES credentials(user_id),
    id BLOB NOT NULL CHECK (length(id) = 16),
    digest BLOB CHECK (length(digest) = 32),
    display_hint BLOB NOT NULL CHECK (length(display_hint) = 4),
    retired_at INTEGER,
    CHECK ((digest IS NULL) = (retired_at IS NOT NULL)),
    PRIMARY KEY (user_id, id)
) STRICT, WITHOUT ROWID;

CREATE TABLE passkeys (
    id BLOB PRIMARY KEY,
    user_id BLOB REFERENCES users(id),
    version INTEGER NOT NULL CHECK (version > 0),
    state BLOB,
    CHECK ((user_id IS NULL) = (state IS NULL))
) STRICT, WITHOUT ROWID;

CREATE INDEX passkeys_by_owner ON passkeys(user_id, id) WHERE user_id IS NOT NULL;

CREATE TABLE spent_passkey_challenges (
    id BLOB PRIMARY KEY CHECK (length(id) = 32)
) STRICT, WITHOUT ROWID;

CREATE TABLE password_throttles (
    login TEXT NOT NULL,
    source BLOB NOT NULL CHECK (length(source) = 16),
    remaining INTEGER,
    paused_until INTEGER,
    CHECK ((remaining IS NULL AND paused_until IS NOT NULL)
        OR (remaining IS NOT NULL AND remaining BETWEEN 1 AND 5 AND paused_until IS NULL)),
    PRIMARY KEY (login, source)
) STRICT, WITHOUT ROWID;

CREATE TABLE pending_password_sign_ins (
    id BLOB PRIMARY KEY CHECK (length(id) = 16),
    digest BLOB NOT NULL UNIQUE CHECK (length(digest) = 32),
    display_hint BLOB NOT NULL CHECK (length(display_hint) = 4),
    user_id BLOB NOT NULL REFERENCES users(id),
    auth_version INTEGER NOT NULL CHECK (auth_version > 0),
    login TEXT NOT NULL,
    source BLOB NOT NULL CHECK (length(source) = 16),
    expires_at INTEGER NOT NULL,
    revoked_at INTEGER
) STRICT, WITHOUT ROWID;

CREATE INDEX pending_password_by_expiry ON pending_password_sign_ins(expires_at, id);
CREATE INDEX live_pending_password_by_owner ON pending_password_sign_ins(user_id, id)
    WHERE revoked_at IS NULL;

CREATE TABLE web_sessions (
    id BLOB PRIMARY KEY CHECK (length(id) = 16),
    user_id BLOB NOT NULL REFERENCES users(id),
    digest BLOB NOT NULL CHECK (length(digest) = 32),
    display_hint BLOB NOT NULL CHECK (length(display_hint) = 4),
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL CHECK (expires_at > created_at),
    revoked_at INTEGER
) STRICT, WITHOUT ROWID;

CREATE INDEX live_web_sessions_by_owner ON web_sessions(user_id, id) WHERE revoked_at IS NULL;

CREATE TABLE invites (
    selector BLOB PRIMARY KEY CHECK (length(selector) = 16),
    digest BLOB CHECK (length(digest) = 32),
    display_hint BLOB NOT NULL CHECK (length(display_hint) = 4),
    expires_at INTEGER NOT NULL,
    retired_at INTEGER,
    CHECK ((digest IS NULL) = (retired_at IS NOT NULL))
) STRICT, WITHOUT ROWID;

CREATE INDEX live_invites_by_selector ON invites(selector) WHERE retired_at IS NULL;

CREATE TABLE settings_instance (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    setup_digest BLOB CHECK (length(setup_digest) = 32),
    setup_display_hint BLOB CHECK (length(setup_display_hint) = 4),
    setup_rotated_at INTEGER,
    version INTEGER CHECK (version > 0),
    public_url TEXT,
    ssh_host TEXT,
    ssh_port INTEGER CHECK (ssh_port BETWEEN 1 AND 65535),
    content_origin TEXT,
    CHECK ((setup_digest IS NULL) = (setup_display_hint IS NULL)
        AND (setup_digest IS NULL) = (setup_rotated_at IS NULL)),
    CHECK ((version IS NULL AND public_url IS NULL AND ssh_host IS NULL
                AND ssh_port IS NULL AND content_origin IS NULL)
        OR (version IS NOT NULL AND public_url IS NOT NULL AND ssh_host IS NOT NULL
                AND ssh_port IS NOT NULL))
) STRICT;

INSERT INTO settings_instance (id) VALUES (1);

CREATE TABLE feature_flags (
    name TEXT PRIMARY KEY,
    version INTEGER NOT NULL CHECK (version > 0),
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1))
) STRICT, WITHOUT ROWID;

CREATE TABLE outbox (
    seq INTEGER PRIMARY KEY AUTOINCREMENT,
    actor BLOB NOT NULL,
    action BLOB
) STRICT;

CREATE TABLE audit (
    seq INTEGER PRIMARY KEY CHECK (seq > 0),
    request_id BLOB NOT NULL CHECK (length(request_id) = 16),
    occurred_at INTEGER NOT NULL,
    actor BLOB NOT NULL,
    action BLOB NOT NULL,
    denied INTEGER NOT NULL CHECK (denied IN (0, 1))
) STRICT;

CREATE TABLE outbox_retention (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    pruned_through INTEGER NOT NULL CHECK (pruned_through >= 0)
) STRICT;

INSERT INTO outbox_retention (id, pruned_through) VALUES (1, 0);

CREATE TABLE outbox_subscribers (
    subscriber TEXT PRIMARY KEY,
    seq INTEGER NOT NULL CHECK (seq > 0)
) STRICT, WITHOUT ROWID;
