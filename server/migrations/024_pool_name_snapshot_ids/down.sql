-- Pools that no longer exist can't be mapped back to an id, so their snapshots keep the name
UPDATE "snapshot"
SET "data" = jsonb_set("data", '{1}', to_jsonb("pool_id"))
FROM "pool_name"
WHERE "resource_type" = 1
  AND "operation" = 2
  AND "data"->>1 = "name"::TEXT;

UPDATE "snapshot"
SET "resource_id" = "pool_id"::TEXT
FROM "pool_name"
WHERE "resource_type" = 1
  AND "resource_id" = "name"::TEXT;