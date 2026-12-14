CREATE TABLE "user_settings" (
    "user_id" BIGINT PRIMARY KEY REFERENCES "user" ON DELETE CASCADE,
    "settings" JSONB NOT NULL
);
