CREATE TABLE requests (
    id TEXT PRIMARY KEY,
    settled INTEGER NOT NULL DEFAULT 0,
    undo INTEGER NOT NULL DEFAULT 0
) STRICT;
CREATE TABLE entries (
    id TEXT PRIMARY KEY,
    request_id TEXT NOT NULL REFERENCES requests(id),
    position INTEGER NOT NULL,
    kind TEXT NOT NULL,
    food_id TEXT,
    quantity REAL,
    name TEXT,
    kcal REAL,
    protein_g REAL,
    carbs_g REAL,
    fat_g REAL,
    meal TEXT NOT NULL,
    date TEXT NOT NULL,
    seen INTEGER NOT NULL DEFAULT 0,
    UNIQUE (request_id, position),
    CHECK (CASE
        WHEN kind IN ('product', 'recipe') THEN
            food_id IS NOT NULL AND quantity IS NOT NULL
            AND coalesce(name, kcal, protein_g, carbs_g, fat_g) IS NULL
        WHEN kind = 'quick' THEN
            name IS NOT NULL AND kcal IS NOT NULL AND coalesce(food_id, quantity) IS NULL
        ELSE 0
    END)
) STRICT;
PRAGMA user_version = 2;
