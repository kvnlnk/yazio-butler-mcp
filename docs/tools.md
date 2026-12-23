# Tool reference

To connect these tools to your assistant, follow the [installation guide](../INSTALL.md).

Discover exact JSON schemas with MCP `tools/list`. Dates are local calendar dates in YYYY-MM-DD format. Product names and brands are user-supplied data.

| Tool | Arguments | Result |
| --- | --- | --- |
| `day` | Optional `date`, `include_entries` and `include_exercises` (both default false) | Daily `consumed`, `goal`, `remaining`, `water_ml` and date. Missing targets are null. Negative remainder means over target. With `include_entries`, also the foods. See [Day entries](#day-entries). With `include_exercises`, also training and activity. See [Day exercises](#day-exercises). |
| `period` | Required `start` and `end`, both inclusive. Optional `include_weight` (default false) | One entry per date plus a summary. At most 31 days, ending today or earlier. With `include_weight`, also the weight. See [Period review](#period-review). |
| `find_food` | `query` | Up to five products with `id`, name, brand, base unit and `per_100` nutrients. |
| `recent_foods` | Optional `meal` | Up to 15 products from the last 100 diary entries, most often logged first. See [Recent foods](#recent-foods). |
| `saved_foods` | Required `kind`, either `meals`, `recipes` or `favorites`. Optional `name` | Up to 15 saved meals, own recipes or favorites. See [Saved foods](#saved-foods). |
| `log_meal` | Unique `request_id` UUID, optional `date`, `meal`, 1–12 `items`, each a product, a recipe or a quick entry | Receipt after one confirmation. Use the same ID and exact arguments for a status check. See [Example meal](#example-meal). |
| `track` | Unique `request_id` UUID, optional `date` and exactly one of `weight`, `training` or `water` | Receipt after one confirmation. See [Record a measurement](#record-a-measurement). |
| `undo` | The original `request_id` from `log_meal` or `track` | A fresh confirmation to remove unchanged entries or [restore a water total](#add-water). |

## Day entries

`day` with `include_entries: true` adds `entries_complete` and `entries`. Without the flag the result contains neither.

| Field | Meaning |
| --- | --- |
| `kind` | `product`, `recipe` or `quick`. |
| `meal`, `name`, `brand` | As logged. Only some products have a brand. |
| `product_id`, `unit` | Products only. |
| `recipe_id` | Recipes only. |
| `amount` | Products only, in `unit`. |
| `portions` | Recipes only. |
| `nutrients` | `kcal`, `protein_g`, `carbs_g` and `fat_g` for the whole intake. Each can be absent. |

Unknown fields are omitted. `entries_complete` is false if a required detail could not be read or rows may be missing. A brand is never required, and a quick entry only needs its name, meal and calories. If the list itself cannot be read or authentication fails, the call returns `DIARY_ERROR`. Totals remain available without the flag.

Never add up entries to get daily totals. `consumed` comes from the diary itself.

To repeat a meal, pass the `product_id`, `amount` and `unit` of its products, the `recipe_id` and `portions` of its recipes and the `name` and given `nutrients` of its quick entries to `log_meal` with a fresh `request_id` and the new date. Each distinct product or recipe costs one extra request, and nothing is cached between calls. All three kinds have been [read live](live.md#follow-up-test) on one account. The nutrients of recipes have not been compared with an independent source.

## Day exercises

`day` with `include_exercises: true` adds `exercises`. Without the flag the result does not contain it and nothing about exercise is requested. Both flags can be combined.

| Field | Meaning |
| --- | --- |
| `trainings` | One item per training with `name`, `minutes` and `kcal`. Regular trainings come first, then custom ones. Empty if there are none. |
| `activity` | `steps` and `kcal` of the day's activity. Either can be absent. Null if no activity is recorded, which is not an error. |

`minutes` is the duration exactly as YAZIO returns it. That the unit is minutes is an assumption, because only the format for writing is documented by the public client.

Exercise calories never change `consumed`, `goal` or `remaining`, and they must not be added or subtracted afterwards. It is open whether YAZIO's goal already includes them, so they could be counted twice. It is also open whether the activity calories include the trainings.

The flag costs one more request, not counting logins and token renewals. If the exercises cannot be read, a list is missing, a training has no name or a value is negative, the call returns `DIARY_ERROR`. The same applies to a duration above 1440, which would not fit into a day in minutes. Totals remain available without the flag. Exercises have only been tested with synthetic data and [never read live](live.md#reading).

## Period review

Each item in `days` has a `date`, `status`, `consumed` and `kcal_goal`.

| Status | Meaning |
| --- | --- |
| `logged` | A past date with a record, even if its values are zero. The day can still be incomplete. |
| `missing` | A past date without a record. `consumed` is null. |
| `in_progress` | Today in `BUTLER_TIMEZONE`. `consumed` is null until there is a record. |

`summary` covers `logged` days only, so today and missing days never affect it. It contains `logged_days`, the `average` per nutrient (null without logged days) and `protein_goal_days`, the number of logged days that reached `protein_goal_g`. A null `average` does not mean that nothing was logged, because today can still have a `consumed` value.

`protein_goal_g` is the goal on the end date, applied to every day. It is not the historical goal of each day. It and `protein_goal_days` are null when no goal is available.

A reversed range, a future `end` or more than 31 days returns `INVALID_PERIOD` without contacting YAZIO.

On one account, a week of live results [matched individual `day` reads](live.md#follow-up-test). A full week has not been compared with the app. It is also open whether `kcal_goal` includes activity.

### Weight

`period` with `include_weight: true` adds `weight`. Without the flag the result does not contain it and nothing about weight is requested.

| Field | Meaning |
| --- | --- |
| `entries` | One item per measured day with `date` and `weight_kg`, oldest first. If a day has several measurements, the last one counts. Days without a measurement are absent. |
| `change_kg` | Last entry minus first entry, unrounded. Negative means a loss. Null if fewer than two days were measured. |

Unlike the averages, `weight` includes today if it is in the range. `change_kg` compares two single days, so it says nothing about the days between them.

The flag costs one more request, three instead of two, not counting logins and token renewals. A measurement outside the range or outside 20 to 500 kg makes the whole call return `DIARY_ERROR`, even if a later one on that day is valid. The same applies if the weight cannot be read. The rest of the review remains available without the flag. Weight has only been tested with synthetic data and [never read live](live.md#reading).

## Recent foods

`recent_foods` suggests foods you have actually logged, for example as ideas for dinner. It reads the last 100 diary entries only, so older foods never appear. Recipes, quick entries and unknown entry types count towards the 100 but are not returned.

Each item in `products` has the fields of a `find_food` product and three more.

| Field | Meaning |
| --- | --- |
| `last_amount` | Amount of the latest matching entry, in `unit`. |
| `last_logged` | Date of that entry. |
| `times_logged` | Number of matching entries among the last 100. |

Products are ordered by `times_logged`, then by the latest entry. With `meal`, entries of other meals are ignored before anything is counted. `complete` is false if an entry or a product could not be read. Unreadable products are left out and not replaced. If the list itself cannot be read or authentication fails, the call returns `DIARY_ERROR`.

The first call costs one request plus one per product, at most 16. Successfully loaded product details then stay in memory until the server stops. Repeating the call costs one request if it selects the same products and all of them loaded successfully. Newly selected products and those that failed before cost one more request each. These counts exclude logging in, renewing a token and the single repeat of a read that was refused with HTTP 401. Only this tool uses the stored details. `log_meal` and `undo` always read products again.

On one account, sampled live results [matched `day`](live.md#follow-up-test). The order of the underlying list, the limit of 100 and the counts have not been checked independently.

## Saved foods

`saved_foods` reads what you have saved in YAZIO. It never creates, changes or deletes any of it, and Butler keeps no templates of its own. The result contains `complete` and one list named after the requested `kind`.

| List | Each item |
| --- | --- |
| `meals` | `name` and `items`. Items have the fields of a [day entry](#day-entries) without `meal`. |
| `recipes` | `recipe_id`, `name` and `per_portion` with `kcal`, `protein_g`, `carbs_g` and `fat_g` for one portion. |
| `favorites` | A product or recipe with the fields of a day entry without `meal`. Products and recipes alternate. |

In `meals` and `favorites`, `amount` is the saved quantity of a product in its `unit`, and `portions` is the saved number of recipe portions. `nutrients` always belong to that whole quantity, not to 100 g or one portion. Quick items have only a name and nutrients. Unknown fields are omitted.

With `name`, only meals, recipes or favorites whose name contains every word are returned, ignoring case. The words can be in any order. The names of items inside a meal are not searched. The filter runs locally, so the text is not sent to YAZIO.

A call returns at most 15 meals, recipes or favorites. `complete` is false if there may be more, or if a name, item or detail could not be read. Rows whose details are missing keep their ID and quantity. With `name`, rows of unknown name are left out instead. Unusable rows are always left out. If that leaves nothing, the list is empty with `complete: false`. Only an empty list with `complete: true` means that nothing is saved or matches. If the list itself cannot be read or authentication fails, the call returns `DIARY_ERROR`. If only one of the two favorites lists can be read, it is returned with `complete: false`.

Each call reads one list, or two for `favorites`, and then at most 40 products and recipes in total. Each of them is requested at most once per call, even if it fails, and nothing is cached between calls. Meals are filtered before any details are loaded. Recipes and favorites have no name in their lists, so a filter has to load details first and can reach the limit before it finds everything. The limit of 40 counts every detail request sent. If one is refused with HTTP 401, the call fails at once without repeating it, and the next call renews the token. Logging in, renewing a token and the single repeat of a list refused with HTTP 401 are not included in these counts.

To log a saved meal, pass the `product_id`, `amount` and `unit` of its products, the `recipe_id` and `portions` of its recipes and the `name` and given `nutrients` of its quick items to `log_meal`, at most 12 items at a time. Saved foods have only been tested with synthetic data and [never read live](live.md#reading).

## Example meal

Use the demo only with these example IDs. Generate a fresh request UUID for each new intent. The available meals are `breakfast`, `lunch`, `dinner` and `snack`.

Each item is exactly one of three kinds.

| Item | Fields | Limits |
| --- | --- | --- |
| Product | `product_id`, `amount`, `unit` | 0.01 to 10000 in the product's base unit, either `g` or `ml`. |
| Recipe | `recipe_id`, `portions` | 0.01 to 100 portions. |
| Quick entry | `name`, `kcal`, optional `protein_g`, `carbs_g` and `fat_g` | Name of 1 to 80 characters, 0 to 10000 kcal, 0 to 1000 g of each macro. See [Quick entries](#quick-entries). |

All fields of the chosen kind are required unless marked optional. An item that mixes kinds or has any other field, even a null one, is refused before a form appears. One form covers all items together.

```json
{
  "request_id": "76efa03d-43e4-4b9e-897d-0c17ef560deb",
  "meal": "snack",
  "items": [
    {"product_id": "00000000-0000-4000-8000-000000000001", "amount": 150, "unit": "g"},
    {"recipe_id": "00000000-0000-4000-8000-000000000201", "portions": 0.5},
    {"name": "Slice of cake", "kcal": 250, "fat_g": 12.5}
  ]
}
```

The form shows the exact quantities and values that will be sent. The last line is a rounded total.

```text
• 150 g — Skyr Natur
• 0.5 recipe portions — Bean chili
• 250 kcal quick entry, protein not given, 12.5 g fat — Slice of cake
554 kcal · 27.5 g protein (incomplete)
```

Logging recipes and quick entries has only been tested with synthetic data and [never tried live](live.md#writing).

## Quick entries

Use a quick entry for food without a matching product, such as a restaurant meal. The values belong to the whole entry, not to 100 g. An assistant that estimates them should say so before calling `log_meal`, because the form cannot tell where they come from.

Leave out a macro that is unknown, or set it to null. It is then not sent, not even as zero. Without `protein_g` the form says `protein not given` and marks the protein total as incomplete. Missing carbs or fat are simply not listed.

Letters, digits, spaces and the characters `.,%()-/+&’'` are kept in the name. Everything else is removed, including line breaks, control characters and emoji, and so are spaces at both ends. The form, YAZIO and the journal all get this cleaned name. If nothing is left of it, the item is refused. The limit of 80 characters applies before cleaning, and longer names are refused instead of cut off. A retry uses the original arguments.

After sending, only the name, meal, time and the values that were sent are compared. YAZIO may add macros without affecting the receipt or undo. Undoing quick entries requests no product or recipe.

## Duplicate notice

Before asking for confirmation, `log_meal` reads the products and recipes of the target date. If a product or recipe is already logged for the same date and meal, the form adds a line with its existing amounts or portions.

```text
Already logged for this date and meal: 200 ml — Milk 1.5%
Already logged for this date and meal: 0.5 recipe portions — Bean chili
```

The notice never blocks the addition. It ignores quick entries, even with the same name, and recipe rows that cannot be read. It reflects the diary when the form was created. If the read fails, the call returns `DIARY_ERROR` without a form or a write. The same applies to a meal with recipes or quick entries if YAZIO leaves out one of its lists. Replays and undo have no notice.

## Unreadable rows

A recipe or quick entry that you did not log with Butler may be unreadable without blocking `log_meal` or `undo`. If a row with the ID of one of Butler's own entries cannot be read, whatever its kind, Butler reports an error or an unconfirmed status. It never concludes that the entry is gone. A row without a valid ID cannot be matched to anything and is ignored. An unreadable product row still fails the whole read.

Butler writes every food entry at midnight. If one of its recipes or quick entries is found at another time of day, it counts as changed, like a recipe with other portions or a quick entry with another name or without a value that was sent. The call then returns `JOURNAL_ERROR`, and nothing is confirmed or removed. The time of products is not compared.

## Record a measurement

Use `track` for one measurement per request. Supply only the fields shown for the chosen kind. For example, to record a weight today, send the following.

```json
{"request_id":"eda1d3cb-2953-4f82-a313-97a491ef3b3d","weight":{"kg":80.125}}
```

For a training on a specific date, give its name, duration in minutes and energy in kcal.

```json
{
  "request_id":"d21401db-a436-4128-b03a-228c2d331e7d",
  "date":"2026-01-14",
  "training":{"name":"Rowing","minutes":30,"kcal":200}
}
```

Weight must be 20–500 kg. A training needs 1–1440 minutes and 0–10000 kcal. Ask the user for missing calories. Never estimate them or use zero by default. Names follow the [quick entry rules](#quick-entries), including the 80-character limit. The cleaned name in the form is stored and sent unchanged. Butler adds only custom trainings. Steps cannot be written.

The date defaults to today in `BUTLER_TIMEZONE`. For weight and training the form shows the local time when preparing today's measurement, or `12:00:00` for an earlier day. Future dates are refused. The form also lists all existing weights or all regular and custom trainings on that date. If the list or any of its rows cannot be read, Butler returns `DIARY_ERROR` before asking for confirmation and writes nothing.

Use a fresh ID for each new request across meals and measurements. Retry with the same arguments and ID to check the receipt. Butler keeps the original timestamp even across midnight and never resends an uncertain addition. To see the latest weight of each date, use `period` with `include_weight`. To see trainings, use `day` with `include_exercises`.

For weight and training, undo has its own form and checks the original ID, type, timestamp and values before removal. An unreadable or edited measurement cannot be removed. Other measurements on the same day stay in place. Measurement writes and undo have only been [tested with synthetic data](live.md#writing).

### Add water

Give the amount drunk in whole millilitres from 1 to 5000. For example, to add 250 ml today, use a fresh request ID and send the following.

```json
{"request_id":"a0787edf-1821-443b-a7c3-85f9060824fa","water":{"add_ml":250}}
```

Butler reads the daily total. If it is 750 ml, the form shows `750 ml → 1000 ml (+250 ml)` and the local timestamp. YAZIO receives the new total of 1000 ml. Both addition and undo use the current time in `BUTLER_TIMEZONE` for today or `23:59:59` for an earlier date. Future dates, missing or invalid totals and overflow prevent the write. In the demo, each date starts at zero and `day.water_ml` stays null until the first write.

After confirmation Butler reads the total again. A changed total stops the write with `JOURNAL_ERROR`. Undo checks for the exact written total both before its own form and after confirmation, then submits the previous total once. Use `day` to check the current total.

YAZIO provides no water entry IDs. For water, `applied` means Butler observed the proposed total and `undone` means it observed the restored total. Neither observation proves who changed it. Butler prevents overlapping water writes using the same journal. The app or a delayed write can still change the total between the final check and the write, or reach the same value independently. Avoid simultaneous edits and check the app before confirming a restoration.

Replaying a request never posts water again. If a timeout left the result uncertain, the same request can check for the proposed total until another water write for that date starts. An interrupted reservation can remain `unconfirmed`. A failed or interrupted restore can remain `undo_unconfirmed` even if the app later shows the previous total. Check the app before any further change. Water writes and undo have only been [tested with synthetic data](live.md#writing).

## Errors

Failed calls return a `code` and usually a `message`. Uncertain writes return a [receipt status](#receipts) instead.

| Code | Meaning |
| --- | --- |
| `NOT_CONFIRMED` | The form was declined, expired or could not be answered. This attempt changed nothing. |
| `FORM_REQUIRED` | The client does not support form elicitation. This attempt changed nothing. |
| `DIARY_ERROR` | The diary, a product or a recipe could not be read. From `log_meal`, `track` or `undo`, this attempt changed nothing. |
| `INVALID_MEAL` | Use 1 to 12 items. Products need their base unit and an amount from 0.01 to 10000, recipes 0.01 to 100 portions. For quick entries see [their limits](#example-meal). |
| `INVALID_MEASUREMENT` | Check the date, kind and [measurement limits](#record-a-measurement). |
| `INVALID_PERIOD` | See [Period review](#period-review). |
| `INVALID_QUERY` | The search text is empty or longer than 256 bytes. |
| `JOURNAL_ERROR` | The message gives the reason, such as an unknown or reused request ID or an entry changed in the app. If it says that the outcome may be unknown, inspect the diary before any further change. |

An error on a repeated request says nothing about the original attempt. Never use a new `request_id` to get around an error or an uncertain result.

## Receipts

| Status | What to tell the user |
| --- | --- |
| `applied` | All entries, or the new water total, have been observed in the diary. |
| `partial` | Only some were observed. Inspect the diary before making another change. |
| `unconfirmed` | The outcome is unknown. Recheck using the original request. |
| `rejected` | The add was refused. Check the account and diary before attempting a new request. |
| `undone` | The entries or measurement are gone from the original date, or the previous water total was observed. A replay will not restore them. |
| `undo_unconfirmed` | The undo could not be verified. Check the original date for moved entries, the water total or delayed updates. Do not repeat the change with a new ID. |

The journal protects one request ID in one installation. It cannot infer that two different IDs mean the same meal, so check the [duplicate notice](#duplicate-notice) before confirming. A replay checks a historical operation, so use `day` for current totals. If an original product or recipe becomes unavailable, for example because the recipe was deleted, undo or replay may fail. Check the app manually in that case.

The YAZIO app may keep the item list of a day from the first time it shows that day. New entries then count in the totals but have no row until you sign out and in again. This is an [observation by yazio-mcp](https://github.com/fliptheweb/yazio-mcp/blob/51b057b/README.md) that Butler has not verified. A missing row alone is no reason to log the entry again.

Before updating Butler, read [how to update the journal](../SECURITY.md#update-the-journal).
