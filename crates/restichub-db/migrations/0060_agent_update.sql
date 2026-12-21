ALTER TABLE agents
    ADD COLUMN update_request_id uuid,
    ADD COLUMN update_started_at timestamptz,
    ADD COLUMN update_status text CHECK (update_status IN ('pending', 'installed', 'rolled_back', 'failed', 'busy'));
