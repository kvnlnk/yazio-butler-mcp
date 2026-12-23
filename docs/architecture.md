# How an entry reaches the diary

The workspace has three crates. `butler-core` defines the diary interface, nutrition and measurement types, validation, previews and synthetic implementation. `butler-yazio` translates the v15 HTTP payloads and performs token renewal. `yazio-butler` wires them to the MCP handler and the SQLite journal.

```mermaid
sequenceDiagram
    actor User
    participant Client as MCP client
    participant Server as Butler
    participant DB as Local journal
    participant Diary as YAZIO or demo
    Client->>Server: log_meal with request ID
    Server->>DB: Look up previous request
    alt Known ID
        Server-->>Client: Check payload and report prior outcome
    else New request
        Server->>Diary: Resolve products, units and recipes
        Server->>Diary: Read entries of the date
        Server->>Client: Elicit confirmation with preview
        Client->>User: Show date, meal, items, totals and any duplicate notice
        User-->>Client: Confirm or decline
        Client-->>Server: Form result
        alt Confirmed
            Server->>DB: Reserve ID and entries atomically
            Server->>Diary: Submit batch once
            Server->>Diary: Read entries by date
            Server->>DB: Record verified IDs
            Server-->>Client: Receipt or uncertain outcome
        else Declined or timed out
            Server-->>Client: No submission
        end
    end
```

The diagram shows a meal. `track` follows the same steps for a weight or training and reads the existing measurements of that kind before the form. Water has no entry IDs, so its steps differ as described below. `undo` asks for its own confirmation, checks that nothing it would remove or restore has changed and only then sends the change once.

## Decisions

- A subprocess keeps credentials on the same host as the MCP client. There is no remote authentication service.
- An entry is a product with an amount, a recipe with portions or a quick entry with a name and its own values, never a mix.
- A model can supply text for quick entry and training names. Butler cleans each name before the preview. The form, the journal and both diaries require the cleaned name. What the user confirms is therefore what is sent.
- Reading back a quick entry compares only what was sent. Macros added by the diary are not a change, while a missing sent value is.
- The diary reports the IDs of rows that it cannot read. If one of them belongs to Butler, reading has failed. Taking it for absent could turn a failed undo into a success.
- The journal upgrades itself in one transaction and reads its version under the write lock. Parallel starts therefore upgrade it once, and a failure leaves the old version.
- Domain amounts use the product base unit, and recipes count in portions. Conversion from the API nutrient basis happens in the adapter. Totals retain full precision until display.
- Only a successful form response with an explicit positive answer authorizes a change. The server trusts the client to deliver the human response. Each new confirmation is scoped to the resolved request held in that call.
- `track` shares the request table with `log_meal`. Each reservation stores either food entries or one measurement. For weight and training the local time is fixed before the form, and only the original timestamp is used on replay and undo.
- YAZIO stores water as one daily total without entry IDs, so Butler can only observe totals and cannot prove who changed them. The form shows both totals, and the journal stores both totals with the timestamp. After confirmation Butler reads the total again and writes nothing if it has changed. Undo submits the previous total with a new timestamp, and only while the total is still the one Butler wrote. An uncertain restoration is never sent again.
- An empty lock file beside the journal, ending in `.water-lock`, is held exclusively across the final read, the write and its verification. A second water write then stops instead of waiting. The lock is not held while a form is open, and it cannot stop changes made in the app.
- A water write that was sent but not yet observed stays pending, so a replay can still find its total. The next water write for that date expires this state, because a matching total could then belong to the newer change. The older request stays unconfirmed and cannot be undone.
- A SQLite transaction reserves the operation before the write is sent. A crash between reservation and transmission can leave an unresolved request. This is preferable to automatically adding the same meal or measurement again.
- Remote operations lack a cross-system transaction. A lost response, delayed reads, reassigned IDs and edits in the app can limit reconciliation. Undo checks the original dates and values, or the daily total for water. The diary may change between that read and the removal or restoration.
