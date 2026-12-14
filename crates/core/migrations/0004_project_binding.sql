-- The project binding (change create-projects-on-volume, design D4/D6):
-- tickets are stamped with the factory project they were created under
-- (absolute path; NULL = legacy rows, which fall back to the boot-time
-- binding), and the single active binding persists in the one-row
-- `factory_state` table (id is constrained to 1).
ALTER TABLE tickets ADD COLUMN project TEXT NULL;

CREATE TABLE factory_state (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    active_project TEXT NULL,
    updated_at TIMESTAMPTZ NOT NULL
);
INSERT INTO factory_state (id, active_project, updated_at) VALUES (1, NULL, now());
