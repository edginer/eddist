CREATE TABLE IF NOT EXISTS daily_response_lookup (
    day_jst     DATE NOT NULL,
    board_id    UUID NOT NULL,
    author_id   BYTEA NOT NULL,
    created_at  TIMESTAMPTZ NOT NULL,
    response_id UUID NOT NULL,
    PRIMARY KEY (day_jst, board_id, author_id, created_at, response_id)
);
