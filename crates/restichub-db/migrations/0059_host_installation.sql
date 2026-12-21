-- How the hosts of an organization are installed (FR-IN-11, ADR-0057). An organization without a
-- row has the defaults.

CREATE TABLE host_installation (
    tenant_id uuid NOT NULL PRIMARY KEY,
    restic_source text NOT NULL,
    updated_at timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT host_installation_tenant_id_fk FOREIGN KEY (tenant_id) REFERENCES tenants (id),
    CONSTRAINT host_installation_restic_source_check
        CHECK (restic_source IN ('github', 'control_plane'))
);

ALTER TABLE host_installation ENABLE ROW LEVEL SECURITY;
ALTER TABLE host_installation FORCE ROW LEVEL SECURITY;
CREATE POLICY host_installation_tenant ON host_installation
    FOR ALL
    USING (tenant_id = NULLIF(current_setting('restichub.tenant_id', true), '')::uuid)
    WITH CHECK (tenant_id = NULLIF(current_setting('restichub.tenant_id', true), '')::uuid);

GRANT SELECT, INSERT, UPDATE, DELETE ON host_installation TO restichub_app;
