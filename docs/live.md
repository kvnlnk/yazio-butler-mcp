# Live compatibility checklist

A smoke test and a broader follow-up have passed on a single account. General live compatibility has not been established. Use a dedicated test account and a [live build](hermes.md#connect-a-real-account), or your own OAuth client. Keep all personal information out of public reports, logs and fixtures.

## Smoke test

An MCP test client ran an unreleased live build over stdio against one real account. Hermes was not involved, and nothing was compared with the YAZIO app. All results come from Butler's own responses and its reads of the diary.

- Login worked with an email, a password and the bundled client values.
- The daily summary loaded. Two product searches returned results after the `sex` parameter described below was added.
- The preview appeared before the write. Declining it or letting it expire submitted nothing.
- A confirmed snack with one item and a fractional amount was read back as `applied`. Repeating its request ID did not add a duplicate.
- Undo asked for its own confirmation and was read back as `undone`. Calories and macros returned exactly to their earlier values. Replaying the original request afterwards did not recreate the snack.

## Follow-up test

An MCP test client ran a live build of commit `0ac6b8f` over local stdio with protocol 2025-11-25. It used one real account, and a human answered every form. Neither Hermes nor Claude Code was involved. Only the daily totals and targets were compared with the app. The other reads were checked against each other.

- `day` matched the app's rounded calories, macros, targets and remaining values on a day without exercise. Water was returned in millilitres as expected.
- `period` matched individual `day` reads over a week. Missing dates had null values and, like today, did not affect the summary.
- `day` listed a product, a recipe with a fractional portion and a quick entry with only calories as complete. The quick entry was counted once in both `day` and `period`.
- `recent_foods` worked without a filter and for each of the four meals. Sampled products matched `day`. Recipes and quick entries were left out.
- For a product that was already logged, a new request ID led to a form with the duplicate notice, showing the exact name and amount. The form was declined, which returned `NOT_CONFIRMED` and left `day` unchanged. No duplicate was added.
- A confirmed batch of two items with a fractional amount was `applied`, and replaying it changed nothing. A separately confirmed undo restored the day.
- In a second run, an entry was added in the app before the undo. Only the batch was removed.

## Checklist

A checked item has passed on that one account, except for the client items, which name their own setup. Partly covered items are split, and the untested part stays open.

### Reading

- [x] Set only the account email and password. Confirm that login works with the bundled client values.
- [x] Start read-only. Compare a day without exercise with the app, including calories, macros, targets and remaining values. Check that water is in millilitres.
- [ ] Compare the activity-adjusted goals of a day with exercise with the app.
- [x] Call `period` for a week and compare it with individual `day` reads.
- [ ] Compare each day of a full `period` week with the app.
- [x] Confirm that `period` includes a known logged date as `start`, as `end` and as the only day. Check that dates without entries are `missing` and not zeros.
- [x] Confirm that `protein_goal_g` matches the goal on the end date, and that today is `in_progress` and not averaged.
- [ ] Find out what `energy_goal` means in the `period` response. Compare `kcal_goal` with the app's base goal and its activity-adjusted goal.
- [ ] Call `period` with `include_weight`. Confirm that the weight endpoint answers, that its dates have the form `YYYY-MM-DD HH:MM:SS` in local time and that values are in kilograms even if the app shows another unit.
- [ ] Compare `weight` with the app for a day with several measurements, for measurements on `start` and `end`, for a single measured day and for a range without any. Check that nothing outside the range is returned.
- [x] Call `day` with `include_entries` for a product, a recipe with a fractional portion and a quick entry with only calories. Check that `entries_complete` is true and that totals count the quick entry once.
- [ ] Call `day` with `include_exercises` on a day with a regular training, a custom training and steps. Confirm that the endpoint answers with both lists and compare names, calories and steps with the app. Repeat on a day without any of them.
- [ ] Find out the unit of a training's `duration` when reading. Compare `minutes` with the app for a short and a long training.
- [ ] Find out whether training and activity change the daily goal. Compare `goal` and `remaining` before and after adding a training in the app. Check whether the activity calories include trainings.
- [ ] Compare the names, amounts, portions and nutrients of single entries with the app.
- [ ] Compare the nutrients of a recipe, including their per-portion basis, with an independent source such as its label.
- [x] Call `recent_foods` without a `meal` and with each of the four. Compare sampled product IDs, last amounts and dates with `day`. Check that recipes and quick entries are left out.
- [ ] Confirm that the list behind `recent_foods` is newest first and honors the limit of 100. Compare `times_logged` with an independent count.
- [ ] Call `saved_foods` with each `kind`. Confirm that all four list endpoints answer and that empty lists are complete. Compare names, items and quantities with the app.
- [ ] Confirm that `amount` in saved meals and favorites is in the product's base unit, also for an item saved as a serving. Check that the nutrients of a quick item in a saved meal cover the whole item.
- [ ] Confirm that `kind: recipes` lists only the user's own recipes and that `per_portion` matches the app.
- [ ] Log all items of a saved meal, including a quick item, and undo them. Check that the saved meal itself is unchanged.
- [ ] Compare the `recipe_id` of a recipe in `day` with the one in `saved_foods`.
- [ ] Confirm that the consumed items always include all three lists, even when empty. Without them, recipes and quick entries cannot be logged or undone.
- [ ] Compare one solid and one liquid product, the search results and the values per 100 units against package labels.

### Writing

Butler has tested `track` only with synthetic data. The formats below are assumptions from [fliptheweb/yazio-mcp at 51b057b](https://github.com/fliptheweb/yazio-mcp/tree/51b057b/src/api) under `/v15`. These checks remain open.

- [ ] Read `GET /user/bodyvalues?date=…` for a day with no weight and one with several weights. Check whether `weight` is omitted when empty, whether values can be null or missing and whether each row includes a stable ID and local timestamp.
- [ ] Confirm that `GET /user/exercises?date=…` returns both training lists with IDs and timestamps. Compare all existing entries in the form with the app and decline the form.
- [ ] Confirm one weight via `POST /user/bodyvalues` and one custom training via `POST /user/exercises`. Check kilograms, name, minutes and kcal, including fractional values and explicit zero kcal. Compare `day` and `period` with the app.
- [ ] Verify that each ID and local `YYYY-MM-DD HH:MM:SS` time survives read-back unchanged, including noon for a past date. Replay after midnight and check that no second row appears.
- [ ] Edit the time or a value in the app. Verify that undo refuses removal. On unchanged entries, check that `DELETE /user/bodyvalues` and `DELETE /user/exercises/trainings` accept an array with just the original ID and preserve other entries on the same date.
- [ ] Compare `GET /user/water-intake?date=…`, `day.water_ml` and the app. Check the response on a day without any water and whether `water_intake` always contains whole millilitres.
- [ ] Confirm an addition today and on an earlier date via `POST /user/water-intake`. Check that a list containing one local timestamp and the new daily total sets the expected value in the app.
- [ ] Confirm a separate undo on the earlier date. Verify which total wins when both writes use `23:59:59`, including a restoration to zero. Compare the app and both reads again.

The following checks cover meals and the journal.

- [x] Decline an addition. Check for `NOT_CONFIRMED` and an unchanged `day`.
- [x] Request an already logged product under a new request ID. Check that the duplicate notice shows its exact name and amount, then decline so that no duplicate is added.
- [x] Approve a small batch with a fractional amount. Check that the receipt is `applied`, which requires matching IDs, dates, meals and amounts.
- [ ] Compare the raw entry IDs and midnight timestamps with the submitted values and the intended date.
- [x] Replay the identical request ID. Confirm the count stays unchanged. Stop if the IDs or quantities differ.
- [x] Approve an undo and check that `day` returns to its earlier values.
- [x] Make an unrelated entry in the app. Approve undo and verify that the unrelated entry remains.
- [ ] Log a recipe with a fractional number of portions. Check that YAZIO accepts the format, that the receipt is `applied` and that the app shows the same recipe, portions, date and meal.
- [ ] Log a product and a recipe together. Check that both are `applied` after one form, that a replay changes nothing and that one undo removes both.
- [ ] Log a recipe that is already in the meal and check its duplicate notice.
- [ ] Change the portions of a logged recipe in the app. Check that undo refuses to remove anything.
- [ ] Read the raw `date` of a logged recipe. Confirm that YAZIO returns exactly the submitted `YYYY-MM-DD 00:00:00`. With any other time, Butler treats its own recipe as changed, so it is never `applied` and cannot be undone.
- [ ] Find out whether the app can change the time of a logged recipe. If so, change it and check that undo removes nothing.
- [ ] Log an own recipe and one that is not your own, if `day` lists such a recipe.
- [ ] Log a quick entry with only calories and one with all macros. Check that YAZIO accepts both, that the receipts are `applied` and that the app shows the same names, values, date and meal.
- [ ] Read the raw row of a quick entry. Find out whether YAZIO adds missing macros, rounds values, changes the name or returns another time than the submitted midnight. Except for added macros, Butler treats all of these as a change, so the entry is never `applied` and cannot be undone.
- [ ] Log a quick entry with 0 kcal and one with a name of 80 characters. Check that YAZIO neither refuses nor shortens them.
- [ ] Log a product, a recipe and a quick entry together. Check that a replay changes nothing and that one undo removes all three.
- [ ] Change the name, calories or a macro of a logged quick entry in the app. Check that undo refuses to remove anything.
- [ ] Open a day in the app before logging to it. Check whether the new entry counts in the totals without a row, as [observed by yazio-mcp](https://github.com/fliptheweb/yazio-mcp/blob/51b057b/README.md), and whether signing out and in again shows it. Do not log it again.
- [ ] Update journals from versions 1 and 2 to version 3 after [making a copy](../SECURITY.md#update-the-journal). Replay and undo an operation from before the update.

### Clients

- [x] Try the offline [Claude Code walkthrough](claude-code.md#start-with-a-synthetic-diary), confirming an addition and its undo. Passed with Claude Code 2.1.355 and the demo.
- [x] Decline an addition in Claude Code. Check for `NOT_CONFIRMED`, unchanged demo entries and totals, and no retry. Passed with Claude Code 2.1.355 and the demo.
- [ ] Try the offline [Hermes walkthrough](hermes.md) on your client. Verify that every amount, product, date, meal and action is visible before a decision.
- [ ] Try [Remote Control](claude-code.md#use-it-from-your-phone) with the demo. Read the daily totals on the phone, then request an addition and check whether Butler's form appears there and shows every item. Decline it. If no form appears, leave it unanswered for 120 seconds. In both cases, check for `NOT_CONFIRMED` and unchanged totals.
- [ ] Only if the form appeared completely, confirm an addition and its undo on the phone with the demo.
- [ ] Use a live account through Claude Code.
- [ ] Use a live account through Hermes.
- [ ] Document pass/fail results and client versions in the [compatibility issue](https://github.com/kvnlnk/yazio-butler-mcp/issues/1). Use synthetic reproductions for fixes.

## Troubleshooting

Product searches always send `sex=male`, the default of the public [yazio-mcp](https://github.com/fliptheweb/yazio-mcp) client. It is a fixed search parameter. The server neither reads nor changes the sex in your profile. If YAZIO refuses a request, the error names only the HTTP status, for example `request rejected (HTTP 422)`. Include that status in reports.

If a response is ambiguous, inspect the app before any further change. A missing row there [can be outdated](tools.md#receipts), so compare the daily totals too. Do not retry under a new ID simply because the first response was lost.
