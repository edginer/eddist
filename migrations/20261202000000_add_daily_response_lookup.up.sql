CREATE TABLE IF NOT EXISTS daily_response_lookup (
    day_jst DATE NOT NULL,
    board_id BINARY(16) NOT NULL,
    author_id VARBINARY(9) NOT NULL,
    created_at DATETIME(3) NOT NULL,
    response_id BINARY(16) NOT NULL,
    PRIMARY KEY (day_jst, board_id, author_id, created_at, response_id)
) ENGINE=InnoDB;
