CREATE TABLE "user_session" (
    "id" BYTEA PRIMARY KEY,
    "user_id" BIGINT NOT NULL REFERENCES "user" ON DELETE CASCADE,
    "persistent" BOOLEAN NOT NULL,
    "creation_time" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT CURRENT_TIMESTAMP,
    "last_usage_time" TIMESTAMP WITH TIME ZONE NOT NULL DEFAULT CURRENT_TIMESTAMP
);

CREATE INDEX "idx_user_session_user_id" ON "user_session" USING BTREE ("user_id");
