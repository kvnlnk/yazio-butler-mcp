# Tool reference

Discover exact JSON schemas with MCP `tools/list`. Dates are local calendar dates in YYYY-MM-DD format. Product names and brands are user-supplied data.

| Tool | Arguments | Result |
| --- | --- | --- |
| `day` | Optional `date` | Daily `consumed`, `goal`, `remaining`, `water_ml` and date. Missing targets are null. Negative remainder means over target. |
| `period` | Required `start` and `end`, both inclusive | One entry per date plus a summary. At most 31 days, ending today or earlier. See [Period review](#period-review). |
| `find_food` | `query` | Up to five products with `id`, name, brand, base unit and `per_100` nutrients. |
| `log_meal` | Unique `request_id` UUID, optional `date`, `meal`, 1–12 `items` | Receipt after confirmation. Use the same ID and exact arguments for a status check. |
| `undo` | The original `request_id` | A fresh confirmation and removal of the operation's unchanged entries on their original date. |

## Period review

Each item in `days` has a `date`, `status`, `consumed` and `kcal_goal`.

| Status | Meaning |
| --- | --- |
| `logged` | A past date with a record, even if its values are zero. The day can still be incomplete. |
| `missing` | A past date without a record. `consumed` is null. |
| `in_progress` | Today in `BUTLER_TIMEZONE`. `consumed` is null until there is a record. |

`summary` covers `logged` days only, so today and missing days never affect it. It contains `logged_days`, the `average` per nutrient (null without logged days) and `protein_goal_days`, the number of logged days that reached `protein_goal_g`.

`protein_goal_g` is the goal on the end date, applied to every day. It is not the historical goal of each day. It and `protein_goal_days` are null when no goal is available.

A reversed range, a future `end` or more than 31 days returns `INVALID_PERIOD` without contacting YAZIO. The live endpoint behind this tool is [not verified yet](live.md#checklist).

## Example meal

Use the demo only with this example product ID. Generate a fresh request UUID for each new intent. Each quantity must be between 0.01 and 10000 in the product's base unit, either `g` or `ml`. The available meals are `breakfast`, `lunch`, `dinner` and `snack`.

```json
{
  "request_id": "76efa03d-43e4-4b9e-897d-0c17ef560deb",
  "meal": "snack",
  "items": [
    {"product_id": "00000000-0000-4000-8000-000000000001", "amount": 150, "unit": "g"}
  ]
}
```

## Receipts

| Status | What to tell the user |
| --- | --- |
| `applied` | All entries have been observed in the diary. |
| `partial` | Only some were observed. Inspect the diary before making another change. |
| `unconfirmed` | The outcome is unknown. Recheck using the original request. |
| `rejected` | The add was refused. Check the account and diary before attempting a new request. |
| `undone` | The operation has been removed on the original date. A replay will not restore it. |
| `undo_unconfirmed` | Removal could not be verified. Check for moved entries or delayed updates. |

The journal protects one request ID in one installation. It cannot infer that two different IDs mean the same meal. A replay checks a historical operation, so use `day` for current totals. If the original product becomes unavailable, undo or replay may fail. Check the app manually in that case.
