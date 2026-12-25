CREATE TEMPORARY TABLE "snapshot_pool_name" AS
SELECT DISTINCT ON ("pool_id") "pool_id", "name"
FROM (
    SELECT "pool_id"::TEXT, "name"::TEXT, NULL::BIGINT AS "snapshot_id"
    FROM "pool_name"
    WHERE "order" = 0
    UNION ALL
    SELECT "resource_id", "data"->'names'->>0, "id"
    FROM "snapshot"
    WHERE "resource_type" = 1
      AND "operation" IN (0, 3)
      AND "data"->'names'->>0 IS NOT NULL
      AND ("data"->'names' ? "resource_id") IS NOT TRUE
) AS "candidate"
ORDER BY "pool_id", "snapshot_id" DESC NULLS FIRST;

UPDATE "snapshot"
SET "data" = jsonb_set("data", '{1}', to_jsonb("name"))
FROM "snapshot_pool_name"
WHERE "resource_type" = 1
  AND "operation" = 2
  AND "data"->>1 = "pool_id";

-- Due to a bug, pools created by editing a post were already recorded by name instead of id
UPDATE "snapshot"
SET "resource_id" = "name"
FROM "snapshot_pool_name"
WHERE "resource_type" = 1
  AND "resource_id" = "pool_id"
  AND ("data"->'names' ? "resource_id") IS NOT TRUE;

DROP TABLE "snapshot_pool_name";