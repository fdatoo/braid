CREATE TABLE pending_password_sign_ins (
    digest BLOB PRIMARY KEY CHECK (length(digest) = 32),
    user_id BLOB NOT NULL REFERENCES users(id),
    auth_version INTEGER NOT NULL CHECK (auth_version > 0),
    login TEXT NOT NULL,
    source BLOB NOT NULL CHECK (length(source) = 16),
    expires_at INTEGER NOT NULL
) STRICT, WITHOUT ROWID;

CREATE INDEX pending_password_by_expiry ON pending_password_sign_ins(expires_at, digest);
