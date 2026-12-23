# How an entry reaches the diary

The workspace has three crates. `butler-core` defines the diary interface, nutrition types, quantity validation, preview and synthetic implementation. `butler-yazio` translates the v15 HTTP payloads and performs token renewal. `yazio-butler` wires them to the MCP handler and the SQLite journal.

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

## Decisions

- A subprocess keeps credentials on the same host as the MCP client. There is no remote authentication service.
- An entry is a product with an amount, a recipe with portions or a quick entry with a name and its own values, never a mix.
- A model can supply text for quick entry and training names. Butler cleans each name before the preview. The form, the journal and both diaries require the cleaned name. What the user confirms is therefore what is sent.
- Reading back a quick entry compares only what was sent. Macros added by the diary are not a change, while a missing sent value is.
- The diary reports the IDs of rows that it cannot read. If one of them belongs to Butler, reading has failed. Taking it for absent could turn a failed undo into a success.
- The journal upgrades itself in one transaction and reads its version under the write lock. Parallel starts therefore upgrade it once, and a failure leaves the old version.
- Domain amounts use the product base unit, and recipes count in portions. Conversion from the API nutrient basis happens in the adapter. Totals retain full precision until display.
- Only a successful form response with an explicit positive answer authorizes a change. The server trusts the client to deliver the human response. Each new confirmation is scoped to the resolved request held in that call.
- `track` shares the request table with `log_meal`. Each reservation stores either food entries or one measurement. For measurements the local time is fixed before the form, and only the original timestamp is used on replay and undo. The schema reserves room for daily totals before and after a possible future water update without a diary ID. There is no tool to write water.
- A SQLite transaction reserves the operation before network I/O. A crash between reservation and transmission can leave an unresolved request. This is preferable to automatically adding another meal.
- Remote operations lack a cross-system transaction. A lost response, delayed reads, reassigned IDs and edits in the app can limit reconciliation. Undo checks the original dates and values. The API may change between the read and deletion.
