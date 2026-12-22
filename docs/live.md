# Live compatibility checklist

One smoke test has passed on a single account. General live compatibility has not been established. Use a dedicated test account and a [live build](hermes.md#connect-a-real-account), or your own OAuth client. Keep all personal information out of public reports, logs and fixtures.

## Smoke test

An MCP test client ran an unreleased live build over stdio against one real account. Hermes was not involved, and nothing was compared with the YAZIO app. All results come from Butler's own responses and its reads of the diary.

- Login worked with an email, a password and the bundled client values.
- The daily summary loaded. Two product searches returned results after the `sex` parameter described below was added.
- The preview appeared before the write. Declining it or letting it expire submitted nothing.
- A confirmed snack with one item and a fractional amount was read back as `applied`. Repeating its request ID did not add a duplicate.
- Undo asked for its own confirmation and was read back as `undone`. Calories and macros returned exactly to their earlier values. Replaying the original request afterwards did not recreate the snack.

## Checklist

A checked item has passed on that one account. Items that were only partly covered stay open.

- [x] Set only the account email and password. Confirm that login works with the bundled client values.
- [ ] Start read-only. Compare the selected local day, calories, macros, water units and activity-adjusted goals with the app.
- [ ] Call `period` for a past week and compare each day's calories and macros with the app. Its endpoint is known only from the public yazio-mcp client and has never been called live.
- [ ] Confirm that `period` includes both the `start` and `end` dates. Check whether days without entries are absent or returned as zeros, since zeros count as `logged`.
- [ ] Find out what `energy_goal` means in the `period` response. Compare `kcal_goal` with the app's base goal and its activity-adjusted goal.
- [ ] Call `day` with `include_entries` for a day with a product, a recipe and a quick entry. Compare names, amounts, portions and nutrients with the app. The recipe endpoint, the recipe and quick entry fields and the per-portion basis have never been checked live.
- [ ] Call `recent_foods` with and without a `meal` and compare the products, last amounts, dates and counts with the app. Confirm that the list is newest first, honors the limit of 100 and marks products with the type `product`. Its endpoint is known only from the public yazio-mcp client and has never been called live.
- [ ] Compare one solid and one liquid product, the search results and the values per 100 units against package labels.
- [ ] Try the offline [Hermes walkthrough](hermes.md) on your client. Verify that every amount, product, date, meal and action is visible before a decision.
- [ ] On a test diary, enable writes and decline an addition. Check that the app did not change.
- [ ] Approve a small batch with a fractional amount. Confirm the day, meal, amounts and original client-generated IDs survive the round trip. Check midnight timestamps against the intended date.
- [x] Replay the identical request ID. Confirm the count stays unchanged. Stop if the IDs or quantities differ.
- [ ] Make an unrelated entry in the app. Approve undo and verify that the unrelated entry remains.
- [ ] Document pass/fail results and client versions in the [compatibility issue](https://github.com/kvnlnk/yazio-butler-mcp/issues/1). Use synthetic reproductions for fixes.

## Troubleshooting

Product searches always send `sex=male`, the default of the public [yazio-mcp](https://github.com/fliptheweb/yazio-mcp) client. It is a fixed search parameter. The server neither reads nor changes the sex in your profile. If YAZIO refuses a request, the error names only the HTTP status, for example `request rejected (HTTP 422)`. Include that status in reports.

If a response is ambiguous, inspect the app before any further change. Do not retry under a new ID simply because the first response was lost.
