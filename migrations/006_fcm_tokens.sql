CREATE TABLE IF NOT EXISTS fcm_tokens (
    fcm_token TEXT PRIMARY KEY,
    device_token UUID NOT NULL,
    employee_id INT,
    updated_at TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

CREATE INDEX IF NOT EXISTS idx_fcm_tokens_device ON fcm_tokens(device_token);
CREATE INDEX IF NOT EXISTS idx_fcm_tokens_emp ON fcm_tokens(employee_id);
