-- Schema 1 did not record the client or when a session was last used.
ALTER TABLE main.web_sessions ADD COLUMN last_used_at INTEGER
    CHECK (last_used_at >= created_at AND last_used_at < expires_at);
ALTER TABLE main.web_sessions ADD COLUMN device_description TEXT
    CHECK (length(CAST(device_description AS BLOB)) <= 256);
ALTER TABLE main.web_sessions ADD COLUMN ip_address TEXT
    CHECK ((ip_address IS NULL) = (device_description IS NULL)
        AND (ip_address IS NULL OR length(ip_address) BETWEEN 2 AND 39));
