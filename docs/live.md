# Live compatibility checklist

Live compatibility has not been established. Use a dedicated test account and a [live build](hermes.md#connect-a-real-account), or your own OAuth client. Keep all personal information out of public reports, logs and fixtures.

- [ ] Start read-only with only the account email and password set. Confirm that login works with the bundled client values.
- [ ] Compare the selected local day, calories, macros, water units and activity-adjusted goals with the app.
- [ ] Compare one solid and one liquid product, the search results and the values per 100 units against package labels.
- [ ] Try the offline [Hermes walkthrough](hermes.md) on your client. Verify that every amount, product, date, meal and action is visible before a decision.
- [ ] On a test diary, enable writes and decline an addition. Check that the app did not change.
- [ ] Approve a small batch with a fractional amount. Confirm the day, meal, amounts and original client-generated IDs survive the round trip. Check midnight timestamps against the intended date.
- [ ] Replay the identical request ID. Confirm the count stays unchanged. Stop if the IDs or quantities differ.
- [ ] Make an unrelated entry in the app. Approve undo and verify that the unrelated entry remains.
- [ ] Document pass/fail results and client versions in the [compatibility issue](https://github.com/kvnlnk/yazio-butler-mcp/issues/1). Use synthetic reproductions for fixes.

If a response is ambiguous, inspect the app before any further change. Do not retry under a new ID simply because the first response was lost.
