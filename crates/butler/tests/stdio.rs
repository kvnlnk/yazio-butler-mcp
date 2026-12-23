//! Exercise the real executable, including the server-to-client confirmation.
use jiff::{ToSpan, civil::Date};
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines},
    process::{Child, ChildStdout, Command},
    time::timeout,
};

struct Client {
    child: Child,
    out: Lines<BufReader<ChildStdout>>,
}
impl Client {
    async fn start(approval: bool, read_only: bool) -> Self {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_yazio-butler"));
        cmd.env_clear().args(["serve", "--demo"]);
        if read_only {
            cmd.arg("--read-only");
        }
        Self::connect(cmd, approval).await
    }

    async fn connect(mut cmd: Command, approval: bool) -> Self {
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().unwrap();
        let out = BufReader::new(child.stdout.take().unwrap()).lines();
        let mut c = Self { child, out };
        let capabilities = if approval {
            json!({"elicitation":{"form":{}}})
        } else {
            json!({})
        };
        c.send(json!({"jsonrpc":"2.0","method":"initialize","id":1,"params":{
            "protocolVersion":"2025-11-25","capabilities":capabilities,"clientInfo":{"name":"test","version":"1"}}})).await;
        assert_eq!(c.read().await["result"]["protocolVersion"], "2025-11-25");
        c.send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}))
            .await;
        c
    }
    async fn send(&mut self, v: Value) {
        self.child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(format!("{v}\n").as_bytes())
            .await
            .unwrap();
    }
    async fn read(&mut self) -> Value {
        let line = timeout(Duration::from_secs(5), self.out.next_line())
            .await
            .unwrap()
            .unwrap()
            .expect("MCP reply");
        serde_json::from_str(&line).unwrap()
    }
    async fn call(&mut self, name: &str, args: Value) -> Value {
        self.send(json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":name,"arguments":args}})).await;
        self.read().await
    }
    async fn total(&mut self) -> f64 {
        self.call("day", json!({})).await["result"]["structuredContent"]["consumed"]["kcal"]
            .as_f64()
            .unwrap()
    }
    async fn meal(&mut self) -> Value {
        let result = self.call("find_food", json!({"query":"skyr"})).await;
        let id = &result["result"]["structuredContent"]["products"][0]["id"];
        assert!(id.is_string(), "{result}");
        json!({"request_id":uuid::Uuid::new_v4(),"meal":"breakfast","items":[{"product_id":id,"amount":250,"unit":"g"}]})
    }
    async fn confirm(&mut self, prompt: Value, answer: bool) -> Value {
        assert_eq!(prompt["method"], "elicitation/create", "{prompt}");
        assert!(
            prompt["params"]["message"]
                .as_str()
                .unwrap()
                .contains("250 g")
        );
        self.send(json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"action":"accept","content":{"confirm":answer}}})).await;
        self.read().await
    }
}

#[tokio::test]
async fn requires_confirmation_and_undo_targets_one_operation() {
    let mut c = Client::start(true, false).await;
    let before = c.total().await;
    let args = c.meal().await;
    let prompt = c.call("log_meal", args.clone()).await;
    c.confirm(prompt, false).await;
    assert_eq!(c.total().await, before);
    let prompt = c.call("log_meal", args.clone()).await;
    let result = c.confirm(prompt, true).await;
    assert_eq!(
        result["result"]["structuredContent"]["request_id"], args["request_id"],
        "{result}"
    );
    assert!(c.total().await > before);
    let prompt = c
        .call("undo", json!({"request_id":args["request_id"]}))
        .await;
    c.confirm(prompt, true).await;
    assert_eq!(c.total().await, before);
}

#[tokio::test]
async fn day_lists_entries_only_on_request() {
    let mut c = Client::start(false, true).await;
    let absent = c.call("day", json!({})).await["result"]["structuredContent"].clone();
    let off = c.call("day", json!({"include_entries":false})).await;
    assert_eq!(off["result"]["structuredContent"], absent);
    let mut keys: Vec<_> = absent.as_object().unwrap().keys().collect();
    keys.sort_unstable();
    assert_eq!(keys, ["consumed", "date", "goal", "remaining", "water_ml"]);

    let on = c.call("day", json!({"include_entries":true})).await;
    let mut on = on["result"]["structuredContent"].clone();
    let on = on.as_object_mut().unwrap();
    assert_eq!(on.remove("entries_complete"), Some(json!(true)));
    let entries = on.remove("entries").unwrap();
    assert_eq!(entries.as_array().unwrap().len(), 3);
    assert_eq!(
        entries[2],
        json!({
            "kind":"product","meal":"breakfast","name":"Banana",
            "product_id":"00000000-0000-4000-8000-000000000002","unit":"g","amount":100.0,
            "nutrients":{"kcal":89.0,"protein_g":1.1,"carbs_g":22.8,"fat_g":0.3},
        })
    );
    assert_eq!(json!(on), absent);
}

#[tokio::test]
async fn day_adds_demo_exercises_only_on_request_and_never_offsets_them() {
    let (mut c, today) = demo_in("Europe/Berlin").await;
    let ago = |days: i64| today.checked_sub(days.days()).unwrap();
    let both = json!({
        "trainings": [
            {"name":"Cycling","minutes":30.0,"kcal":240.0},
            {"name":"Gardening","minutes":45.0,"kcal":180.0},
        ],
        "activity": {"steps":6500,"kcal":210.0},
    });
    let no_activity = json!({
        "trainings": [{"name":"Running","minutes":40.0,"kcal":420.0}],
        "activity": null,
    });
    let nothing = json!({"trainings":[],"activity":null});
    for (date, expected) in [(today, both), (ago(1), no_activity), (ago(2), nothing)] {
        let mut day = async |mut args: Value| {
            args["date"] = json!(date);
            c.call("day", args).await["result"]["structuredContent"].clone()
        };
        let plain = day(json!({})).await;
        assert!(plain.get("exercises").is_none(), "{plain}");
        assert_eq!(day(json!({"include_exercises":false})).await, plain);
        let entries = day(json!({"include_entries":true})).await;

        // Everything else, above all consumed, goal and remaining, stays the same.
        for (args, unchanged) in [
            (json!({"include_exercises":true}), plain),
            (
                json!({"include_exercises":true,"include_entries":true}),
                entries,
            ),
        ] {
            let mut on = day(args).await;
            let exercises = on.as_object_mut().unwrap().remove("exercises");
            assert_eq!(exercises.as_ref(), Some(&expected));
            assert_eq!(on, unchanged);
        }
    }
}

/// Accepts the one expected confirmation and returns the final reply.
async fn accept(c: &mut Client, prompt: Value) -> Value {
    assert_eq!(prompt["method"], "elicitation/create", "{prompt}");
    let answer = json!({"action":"accept","content":{"confirm":true}});
    c.send(json!({"jsonrpc":"2.0","id":prompt["id"],"result":answer}))
        .await;
    c.read().await
}

#[tokio::test]
async fn breakfast_is_repeated_on_another_date_and_undone() {
    let mut c = Client::start(true, false).await;
    let day = c.call("day", json!({"include_entries":true})).await;
    let day = &day["result"]["structuredContent"];
    let today: Date = day["date"].as_str().unwrap().parse().unwrap();
    let tomorrow = today.tomorrow().unwrap();
    let items: Vec<_> = day["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["meal"] == "breakfast")
        .map(|entry| {
            json!({
                "product_id":entry["product_id"],"amount":entry["amount"],"unit":entry["unit"],
            })
        })
        .collect();
    assert_eq!(items.len(), 3);
    let query = json!({"date":tomorrow,"include_entries":true});
    let before = c.call("day", query.clone()).await["result"]["structuredContent"].clone();
    assert_eq!(before["entries"], json!([]));

    let id = uuid::Uuid::new_v4();
    let args = json!({"request_id":id,"date":tomorrow,"meal":"breakfast","items":items});
    let prompt = c.call("log_meal", args).await;
    let result = accept(&mut c, prompt).await;
    assert_eq!(
        result["result"]["structuredContent"]["status"], "applied",
        "{result}"
    );
    let copied = c.call("day", query.clone()).await["result"]["structuredContent"].clone();
    assert_eq!(copied["entries"], day["entries"]);
    assert_eq!(copied["consumed"], day["consumed"]);

    let prompt = c.call("undo", json!({"request_id":id})).await;
    let result = accept(&mut c, prompt).await;
    assert_eq!(
        result["result"]["structuredContent"]["status"], "undone",
        "{result}"
    );
    let after = c.call("day", query).await["result"]["structuredContent"].clone();
    assert_eq!(after, before);
}

#[tokio::test]
async fn saved_foods_list_every_demo_kind_read_only() {
    let mut c = Client::start(false, true).await;
    c.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))
        .await;
    let list = c.read().await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let tool = tools.iter().find(|tool| tool["name"] == "saved_foods");
    let tool = tool.unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    assert_eq!(tool["inputSchema"]["required"], json!(["kind"]));
    let description = tool["description"].as_str().unwrap();
    assert!(
        description.contains("Complete items can be passed to log_meal."),
        "{tool}"
    );

    let mut saved = async |args: Value| {
        let reply = c.call("saved_foods", args).await;
        reply["result"]["structuredContent"].clone()
    };
    let chili = "00000000-0000-4000-8000-000000000201";
    let meals = saved(json!({"kind":"meals","name":"BOX lunch"})).await;
    assert_eq!(
        meals,
        json!({"complete":true,"meals":[{"name":"Lunch box","items":[
            {"kind":"product","name":"Vollkornbrot",
             "product_id":"00000000-0000-4000-8000-000000000007","unit":"g","amount":100.0,
             "nutrients":{"kcal":210.0,"protein_g":7.0,"carbs_g":38.0,"fat_g":1.5}},
            {"kind":"recipe","name":"Bean chili","recipe_id":chili,"portions":0.5,
             "nutrients":{"kcal":210.0,"protein_g":11.0,"carbs_g":26.0,"fat_g":5.0}},
            {"kind":"quick","name":"Dressing","nutrients":{"kcal":90.0}},
        ]}]})
    );
    let recipes = saved(json!({"kind":"recipes","name":"chili"})).await;
    assert_eq!(
        recipes,
        json!({"complete":true,"recipes":[{"recipe_id":chili,"name":"Bean chili",
            "per_portion":{"kcal":420.0,"protein_g":22.0,"carbs_g":52.0,"fat_g":10.0}}]})
    );
    let favorites = saved(json!({"kind":"favorites"})).await;
    assert_eq!(favorites["complete"], true);
    let rows = favorites["favorites"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{favorites}");
    assert_eq!(
        (&rows[0]["amount"], &rows[0]["unit"]),
        (&json!(200.0), &json!("g"))
    );
    assert_eq!(
        (&rows[1]["portions"], &rows[1]["recipe_id"]),
        (&json!(1.5), &json!(chili))
    );

    for kind in ["meals", "recipes", "favorites"] {
        let none = saved(json!({"kind":kind,"name":"pizza"})).await;
        assert_eq!(none, json!({"complete":true,kind:[]}));
        let all = saved(json!({"kind":kind})).await;
        assert_eq!(saved(json!({"kind":kind,"name":" "})).await, all);
    }
    for args in [
        json!({}),
        json!({"kind":"snacks"}),
        json!({"kind":"meals","limit":5}),
    ] {
        let reply = c.call("saved_foods", args).await;
        assert!(
            reply.get("error").is_some() || reply["result"]["isError"] == true,
            "{reply}"
        );
    }
}

#[tokio::test]
async fn saved_meal_is_logged_with_one_confirmation_and_undone() {
    let mut c = Client::start(true, false).await;
    let saved = c
        .call("saved_foods", json!({"kind":"meals","name":"breakfast"}))
        .await;
    let saved = &saved["result"]["structuredContent"]["meals"];
    assert_eq!(saved.as_array().unwrap().len(), 1, "{saved}");
    let saved = saved[0]["items"].as_array().unwrap();
    assert_eq!(saved.len(), 3);
    let items: Vec<_> = saved
        .iter()
        .map(|item| {
            assert_eq!(item["kind"], "product");
            json!({"product_id":item["product_id"],"amount":item["amount"],"unit":item["unit"]})
        })
        .collect();

    let today = c.call("day", json!({})).await;
    let today = &today["result"]["structuredContent"]["date"];
    let today: Date = today.as_str().unwrap().parse().unwrap();
    let query = json!({"date":today.tomorrow().unwrap(),"include_entries":true});
    let before = c.call("day", query.clone()).await["result"]["structuredContent"].clone();
    assert_eq!(before["entries"], json!([]));

    let id = uuid::Uuid::new_v4();
    let args = json!({"request_id":id,"date":query["date"],"meal":"breakfast","items":items});
    let prompt = c.call("log_meal", args).await;
    let message = prompt["params"]["message"].as_str().unwrap();
    for line in [
        "60 g — Haferflocken",
        "250 ml — Milk 1.5%",
        "120 g — Banana",
    ] {
        assert!(message.contains(line), "{message}");
    }
    // `accept` answers one form. A second one would be returned instead of the receipt.
    let result = accept(&mut c, prompt).await;
    let status = &result["result"]["structuredContent"]["status"];
    assert_eq!(status, "applied", "{result}");
    let logged = c.call("day", query.clone()).await["result"]["structuredContent"].clone();
    let mut entries = logged["entries"].as_array().unwrap().clone();
    for entry in &mut entries {
        let meal = entry.as_object_mut().unwrap().remove("meal");
        assert_eq!(meal, Some(json!("breakfast")));
    }
    assert_eq!(&entries, saved);

    let prompt = c.call("undo", json!({"request_id":id})).await;
    let result = accept(&mut c, prompt).await;
    let status = &result["result"]["structuredContent"]["status"];
    assert_eq!(status, "undone", "{result}");
    let after = c.call("day", query).await["result"]["structuredContent"].clone();
    assert_eq!(after, before);
}

#[tokio::test]
async fn demo_notices_a_product_already_in_the_meal() {
    let mut c = Client::start(true, false).await;
    for (meal, noticed) in [("breakfast", true), ("lunch", false)] {
        let args = json!({"request_id":uuid::Uuid::new_v4(),"meal":meal,"items":[
            {"product_id":"00000000-0000-4000-8000-000000000004","amount":100,"unit":"ml"}]});
        let prompt = c.call("log_meal", args).await;
        let message = prompt["params"]["message"].as_str().unwrap();
        let notice = "Already logged for this date and meal: 200 ml — Milk 1.5%";
        assert_eq!(message.contains(notice), noticed, "{message}");
        let result = accept(&mut c, prompt).await;
        let status = &result["result"]["structuredContent"]["status"];
        assert_eq!(status, "applied", "{result}");
    }
}

#[tokio::test]
async fn unsupported_client_and_read_only_mode_cannot_write() {
    for read_only in [true, false] {
        let mut c = Client::start(false, read_only).await;
        c.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))
            .await;
        let list = c.read().await;
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), if read_only { 5 } else { 8 });
        assert!(list.to_string().len() < 20000);
        for tool in tools {
            assert!(tool["outputSchema"].is_object(), "{tool}");
        }
        let before = c.total().await;
        let args = c.meal().await;
        let reply = c.call("log_meal", args).await;
        assert!(
            reply.get("error").is_some() || reply["result"]["isError"] == true,
            "{reply}"
        );
        assert_eq!(c.total().await, before);
    }
}

/// Starts a read-only demo in `zone` and returns its local date.
async fn demo_in(zone: &str) -> (Client, Date) {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_yazio-butler"));
    cmd.env_clear()
        .env("BUTLER_TIMEZONE", zone)
        .args(["serve", "--demo", "--read-only"]);
    let mut c = Client::connect(cmd, false).await;
    let day = c.call("day", json!({})).await;
    let today = &day["result"]["structuredContent"]["date"];
    let today = today.as_str().unwrap().parse().unwrap();
    (c, today)
}

#[tokio::test]
async fn period_reviews_a_demo_week_read_only() {
    let (mut c, today) = demo_in("Europe/Berlin").await;
    c.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))
        .await;
    let list = c.read().await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let tool = tools.iter().find(|tool| tool["name"] == "period").unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    let required = tool["inputSchema"]["required"].as_array().unwrap();
    assert!(required.contains(&json!("start")) && required.contains(&json!("end")));
    let goal = tool["outputSchema"]["properties"]["protein_goal_g"]["description"].as_str();
    assert!(goal.unwrap().contains("not historical"), "{tool}");

    let start = today.checked_sub(6.days()).unwrap();
    let reply = c.call("period", json!({"start":start,"end":today})).await;
    let review = &reply["result"]["structuredContent"];
    assert_eq!(review["start"], start.to_string(), "{reply}");
    assert_eq!(review["end"], today.to_string(), "{reply}");
    for (day, offset) in review["days"].as_array().unwrap().iter().zip(0_i64..) {
        let date = start.checked_add(offset.days()).unwrap();
        assert_eq!(day["date"], date.to_string(), "{reply}");
    }
    let statuses: Vec<_> = review["days"]
        .as_array()
        .unwrap()
        .iter()
        .map(|day| day["status"].as_str().unwrap())
        .collect();
    assert_eq!(
        statuses,
        [
            "missing",
            "missing",
            "logged",
            "missing",
            "logged",
            "logged",
            "in_progress"
        ],
        "{reply}"
    );
    assert_eq!(review["days"][0]["consumed"], Value::Null);
    assert_eq!(review["days"][6]["consumed"]["kcal"], 369.0);
    assert_eq!(review["protein_goal_g"], 125.0);
    assert_eq!(review["summary"]["logged_days"], 3);
    assert_eq!(review["summary"]["protein_goal_days"], 1);
    assert!(review["summary"]["average"]["kcal"].is_f64());
}

#[tokio::test]
async fn period_adds_demo_weight_only_on_request() {
    let (mut c, today) = demo_in("Europe/Berlin").await;
    let ago = |days: i64| today.checked_sub(days.days()).unwrap();
    let range = json!({"start":ago(6),"end":today});
    let absent = c.call("period", range.clone()).await["result"]["structuredContent"].clone();
    let mut keys: Vec<_> = absent.as_object().unwrap().keys().collect();
    keys.sort_unstable();
    assert_eq!(keys, ["days", "end", "protein_goal_g", "start", "summary"]);

    let mut args = range;
    args["include_weight"] = json!(false);
    let off = c.call("period", args.clone()).await;
    assert_eq!(off["result"]["structuredContent"], absent, "{off}");

    args["include_weight"] = json!(true);
    let on = c.call("period", args.clone()).await;
    let mut on = on["result"]["structuredContent"].clone();
    let weight = on.as_object_mut().unwrap().remove("weight");
    assert_eq!(
        weight,
        Some(json!({
            "entries": [
                {"date":ago(6),"weight_kg":80.5},
                {"date":ago(4),"weight_kg":81.0},
                {"date":ago(1),"weight_kg":79.75},
            ],
            "change_kg": -0.75,
        }))
    );
    assert_eq!(on, absent);

    // One day is not a change. The field stays present as null.
    for (day, entries) in [
        (ago(1), json!([{"date":ago(1),"weight_kg":79.75}])),
        (today, json!([])),
    ] {
        let args = json!({"start":day,"end":day,"include_weight":true});
        let reply = c.call("period", args).await;
        assert_eq!(
            reply["result"]["structuredContent"]["weight"],
            json!({"entries":entries,"change_kg":null}),
            "{reply}"
        );
    }
}

#[tokio::test]
async fn recent_foods_suggest_demo_dinners_read_only() {
    let (mut c, today) = demo_in("Europe/Berlin").await;
    c.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))
        .await;
    let list = c.read().await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let tool = tools.iter().find(|tool| tool["name"] == "recent_foods");
    let tool = tool.unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], true);
    let description = tool["description"].as_str().unwrap();
    assert!(description.contains("last 100 entries only"), "{tool}");

    let reply = c.call("recent_foods", json!({"meal":"dinner"})).await;
    let recent = &reply["result"]["structuredContent"];
    assert_eq!(recent["complete"], true, "{reply}");
    let products = recent["products"].as_array().unwrap();
    assert_eq!(products.len(), 2);
    // A find_food product with three more fields.
    let found = c.call("find_food", json!({"query":"chicken"})).await;
    let mut expected = found["result"]["structuredContent"]["products"][0].clone();
    expected["last_amount"] = json!(300.0);
    expected["last_logged"] = json!(today.yesterday().unwrap().to_string());
    expected["times_logged"] = json!(1);
    assert_eq!(products[0], expected);

    let reply = c.call("recent_foods", json!({})).await;
    let products = &reply["result"]["structuredContent"]["products"];
    assert_eq!(products.as_array().unwrap().len(), 6, "{reply}");
    assert_eq!(products[0]["times_logged"], 2);

    for args in [json!({"meal":"brunch"}), json!({"limit":5})] {
        let reply = c.call("recent_foods", args).await;
        assert!(
            reply.get("error").is_some() || reply["result"]["isError"] == true,
            "{reply}"
        );
    }
}

#[tokio::test]
async fn period_uses_the_configured_timezone_and_rejects_invalid_ranges() {
    // These zones are 25 hours apart, so their local dates always differ.
    let (mut east, later) = demo_in("Pacific/Kiritimati").await;
    let (mut west, earlier) = demo_in("Pacific/Pago_Pago").await;
    assert!(later > earlier);

    let range = json!({"start":later,"end":later});
    let reply = east.call("period", range.clone()).await;
    let days = &reply["result"]["structuredContent"]["days"];
    assert_eq!(days[0]["status"], "in_progress", "{reply}");
    let reply = west.call("period", range).await;
    let error = &reply["result"]["structuredContent"];
    assert_eq!(error["code"], "INVALID_PERIOD", "{reply}");

    let ago = |days: i64| earlier.checked_sub(days.days()).unwrap();
    for (start, end) in [(earlier, ago(1)), (ago(31), earlier)] {
        let reply = west.call("period", json!({"start":start,"end":end})).await;
        let error = &reply["result"]["structuredContent"];
        assert_eq!(error["code"], "INVALID_PERIOD", "{reply}");
    }
    for args in [
        json!({}),
        json!({"start":earlier}),
        json!({"end":earlier}),
        json!({"start":null,"end":earlier}),
        json!({"start":earlier,"end":null}),
        json!({"start":"2023-02-29","end":"2023-03-01"}),
        json!({"start":"2024-02-29","end":"01.03.2024"}),
    ] {
        let reply = west.call("period", args).await;
        assert!(
            reply.get("error").is_some() || reply["result"]["isError"] == true,
            "{reply}"
        );
    }
}

#[tokio::test]
async fn tool_schemas_describe_dates_as_iso_strings() {
    let mut c = Client::start(false, false).await;
    c.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))
        .await;
    let list = c.read().await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let schema = |name: &str, kind: &str| {
        let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
        tool[kind].clone()
    };
    let required = |schema: &Value, field: &str| {
        schema["required"]
            .as_array()
            .is_some_and(|fields| fields.contains(&json!(field)))
    };
    let assert_required_date = |schema: &Value, field: &str| {
        let date = &schema["properties"][field];
        assert_eq!(date["type"], "string", "{field}: {schema}");
        assert_eq!(date["format"], "date", "{field}: {schema}");
        assert!(required(schema, field), "{field}: {schema}");
    };
    for name in ["day", "log_meal", "track"] {
        let input = schema(name, "inputSchema");
        let date = &input["properties"]["date"];
        assert_eq!(date["type"], json!(["string", "null"]), "{input}");
        assert_eq!(date["format"], "date", "{input}");
        assert!(!required(&input, "date"), "{input}");
    }
    let output = schema("day", "outputSchema");
    assert_eq!(
        output["properties"]["date"],
        json!({"type":"string","format":"date"})
    );
    assert!(required(&output, "date"), "{output}");

    assert!(output["properties"]["exercises"].is_object(), "{output}");
    assert!(!required(&output, "exercises"), "{output}");
    let minutes = &output["$defs"]["Exercise"]["properties"]["minutes"]["description"];
    assert!(minutes.as_str().unwrap().contains("unverified"), "{output}");
    let input = schema("day", "inputSchema");
    let include_exercises = &input["properties"]["include_exercises"];
    assert_eq!(include_exercises["type"], "boolean", "{input}");
    assert_eq!(include_exercises["default"], false, "{input}");
    assert!(!required(&input, "include_exercises"), "{input}");

    for kind in ["inputSchema", "outputSchema"] {
        let period = schema("period", kind);
        for field in ["start", "end"] {
            assert_required_date(&period, field);
        }
    }
    let period = schema("period", "outputSchema");
    assert_required_date(&period["$defs"]["PeriodDay"], "date");
    assert_required_date(&period["$defs"]["WeightEntry"], "date");
    assert!(period["properties"]["weight"].is_object(), "{period}");
    assert!(!required(&period, "weight"), "{period}");
    let input = schema("period", "inputSchema");
    let include_weight = &input["properties"]["include_weight"];
    assert_eq!(include_weight["type"], "boolean", "{input}");
    assert_eq!(include_weight["default"], false, "{input}");
    assert!(!required(&input, "include_weight"), "{input}");
    let recent = schema("recent_foods", "outputSchema");
    assert_required_date(&recent["$defs"]["RecentFood"], "last_logged");
}

#[tokio::test]
async fn dates_round_trip_as_iso_strings_and_reject_other_formats() {
    let mut c = Client::start(false, true).await;
    let reply = c.call("day", json!({"date":"2024-02-29"})).await;
    assert_eq!(
        reply["result"]["structuredContent"]["date"], "2024-02-29",
        "{reply}"
    );
    let reply = c.call("day", json!({"date":null})).await;
    assert!(
        reply["result"]["structuredContent"]["date"].is_string(),
        "{reply}"
    );
    for date in ["2023-02-29", "29.02.2024"] {
        let reply = c.call("day", json!({"date":date})).await;
        assert!(
            reply.get("error").is_some() || reply["result"]["isError"] == true,
            "{reply}"
        );
    }
}

#[tokio::test]
async fn cancel_decline_or_forged_confirm_never_submit() {
    let mut c = Client::start(true, false).await;
    let before = c.total().await;
    let mut args = c.meal().await;
    for answer in [
        json!({"action":"cancel"}),
        json!({"action":"decline"}),
        json!({"action":"accept","content":{}}),
    ] {
        let prompt = c.call("log_meal", args.clone()).await;
        assert_eq!(prompt["method"], "elicitation/create");
        c.send(json!({"jsonrpc":"2.0","id":prompt["id"],"result":answer}))
            .await;
        assert_eq!(c.read().await["result"]["isError"], true);
        assert_eq!(c.total().await, before);
    }
    args["confirmed"] = json!(true);
    let response = c.call("log_meal", args).await;
    assert!(response.get("error").is_some() || response["result"]["isError"] == true);
    assert_eq!(c.total().await, before);
}

#[tokio::test]
async fn retry_is_a_status_check_even_after_undo() {
    let mut c = Client::start(true, false).await;
    let args = c.meal().await;
    let prompt = c.call("log_meal", args.clone()).await;
    c.confirm(prompt, true).await;
    let total = c.total().await;
    let replay = c.call("log_meal", args.clone()).await;
    assert_eq!(
        replay["result"]["structuredContent"]["status"], "applied",
        "{replay}"
    );
    assert_eq!(c.total().await, total);
    let mut conflict = args.clone();
    conflict["items"][0]["amount"] = json!(300);
    assert_eq!(
        c.call("log_meal", conflict).await["result"]["isError"],
        true
    );
    let prompt = c
        .call("undo", json!({"request_id":args["request_id"]}))
        .await;
    c.confirm(prompt, true).await;
    assert_eq!(
        c.call("log_meal", args).await["result"]["structuredContent"]["status"],
        "undone"
    );
}

// --- Recipes ---

const BREAD: &str = "00000000-0000-4000-8000-000000000007";
const CHILI: &str = "00000000-0000-4000-8000-000000000201";

/// Returns the day after the demo's today, on which nothing is logged.
async fn tomorrow(c: &mut Client) -> Date {
    let day = c.call("day", json!({})).await;
    let today = &day["result"]["structuredContent"]["date"];
    let today: Date = today.as_str().unwrap().parse().unwrap();
    today.tomorrow().unwrap()
}

fn is_failure(reply: &Value) -> bool {
    reply.get("error").is_some() || reply["result"]["isError"] == true
}

#[tokio::test]
async fn mixed_meal_is_logged_once_noticed_and_undone() {
    let mut c = Client::start(true, false).await;
    let query = json!({"date":tomorrow(&mut c).await,"include_entries":true});
    let before = c.call("day", query.clone()).await["result"]["structuredContent"].clone();
    assert_eq!(before["entries"], json!([]));

    let id = uuid::Uuid::new_v4();
    let args = json!({"request_id":id,"date":query["date"],"meal":"lunch","items":[
        {"product_id":BREAD,"amount":100,"unit":"g"},
        {"recipe_id":CHILI,"portions":0.5},
    ]});
    let prompt = c.call("log_meal", args.clone()).await;
    let date = query["date"].as_str().unwrap();
    let preview = format!(
        "{date} · Lunch\n• 100 g — Vollkornbrot\n• 0.5 recipe portions — Bean chili\n\
         420 kcal · 18.0 g protein"
    );
    let expected = format!("Add these items (offline demo)?\n{preview}");
    assert_eq!(prompt["params"]["message"], expected, "{prompt}");
    let result = accept(&mut c, prompt).await;
    let receipt = &result["result"]["structuredContent"];
    assert_eq!(receipt, &json!({"request_id":id,"status":"applied"}));

    let logged = c.call("day", query.clone()).await["result"]["structuredContent"].clone();
    assert_eq!(logged["consumed"]["kcal"], 420.0);
    assert_eq!(
        logged["entries"][1],
        json!({"kind":"recipe","meal":"lunch","name":"Bean chili","recipe_id":CHILI,"portions":0.5,
            "nutrients":{"kcal":210.0,"protein_g":11.0,"carbs_g":26.0,"fat_g":5.0}})
    );

    // A retry needs no form and adds nothing. Other portions are a conflict.
    let replay = c.call("log_meal", args.clone()).await;
    assert_eq!(&replay["result"]["structuredContent"], receipt, "{replay}");
    let mut conflict = args.clone();
    conflict["items"][1]["portions"] = json!(0.75);
    let conflict = c.call("log_meal", conflict).await;
    let code = &conflict["result"]["structuredContent"]["code"];
    assert_eq!(code, "JOURNAL_ERROR", "{conflict}");
    let same = c.call("day", query.clone()).await["result"]["structuredContent"].clone();
    assert_eq!(same, logged);

    // A new request for the same recipe is noticed. Declining it changes nothing.
    let mut again = args.clone();
    again["request_id"] = json!(uuid::Uuid::new_v4());
    again["items"] = json!([{"recipe_id":CHILI,"portions":1}]);
    let prompt = c.call("log_meal", again).await;
    let message = prompt["params"]["message"].as_str().unwrap();
    assert!(
        message.contains("• 1 recipe portion — Bean chili\n"),
        "{message}"
    );
    let notice = "\nAlready logged for this date and meal: 0.5 recipe portions — Bean chili";
    assert!(message.ends_with(notice), "{message}");
    c.send(json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"action":"decline"}}))
        .await;
    let declined = c.read().await;
    let code = &declined["result"]["structuredContent"]["code"];
    assert_eq!(code, "NOT_CONFIRMED", "{declined}");

    let prompt = c.call("undo", json!({"request_id":id})).await;
    let expected = format!("Remove these items (offline demo)?\n{preview}");
    assert_eq!(prompt["params"]["message"], expected, "{prompt}");
    let result = accept(&mut c, prompt).await;
    let status = &result["result"]["structuredContent"]["status"];
    assert_eq!(status, "undone", "{result}");
    let after = c.call("day", query).await["result"]["structuredContent"].clone();
    assert_eq!(after, before);
}

#[tokio::test]
async fn recipe_forms_are_declined_like_product_forms() {
    let mut c = Client::start(true, false).await;
    let date = tomorrow(&mut c).await;
    let args = json!({"request_id":uuid::Uuid::new_v4(),"date":date,"meal":"dinner",
        "items":[{"recipe_id":CHILI,"portions":2}]});
    for answer in [
        json!({"action":"cancel"}),
        json!({"action":"decline"}),
        json!({"action":"accept","content":{}}),
        json!({"action":"accept","content":{"confirm":false}}),
        json!({"action":"accept","content":{"confirm":"true"}}),
    ] {
        let prompt = c.call("log_meal", args.clone()).await;
        assert_eq!(prompt["method"], "elicitation/create", "{prompt}");
        c.send(json!({"jsonrpc":"2.0","id":prompt["id"],"result":answer}))
            .await;
        assert!(is_failure(&c.read().await));
        let day = c.call("day", json!({"date":date})).await;
        let kcal = &day["result"]["structuredContent"]["consumed"]["kcal"];
        assert_eq!(kcal, 0.0, "{day}");
    }
}

#[tokio::test]
async fn item_limits_cover_every_kind_together() {
    let mut c = Client::start(true, false).await;
    let product = json!({"product_id":BREAD,"amount":1,"unit":"g"});
    let recipe = |portions: f64| json!({"recipe_id":CHILI,"portions":portions});
    let args =
        |items: Vec<Value>| json!({"request_id":uuid::Uuid::new_v4(),"meal":"snack","items":items});
    let quick = json!({"name":"Cake","kcal":250});
    let mut full = vec![product.clone(); 4];
    full.extend(vec![recipe(1.0); 4]);
    full.extend(vec![quick.clone(); 4]);
    let mut too_many = full.clone();
    too_many.push(quick);

    for (items, positions) in [
        (vec![recipe(0.01)], 1),
        (vec![recipe(100.0)], 1),
        (full, 12),
    ] {
        let prompt = c.call("log_meal", args(items)).await;
        assert_eq!(prompt["method"], "elicitation/create", "{prompt}");
        let message = prompt["params"]["message"].as_str().unwrap();
        assert_eq!(message.matches("\n• ").count(), positions, "{message}");
        // The next message is the receipt, so there was only one form.
        let result = accept(&mut c, prompt).await;
        let status = &result["result"]["structuredContent"]["status"];
        assert_eq!(status, "applied", "{result}");
    }
    let total = c.total().await;
    for items in [
        vec![],
        too_many,
        vec![recipe(0.0)],
        vec![recipe(0.009)],
        vec![recipe(-1.0)],
        vec![recipe(100.01)],
        vec![product.clone(), recipe(101.0)],
    ] {
        let reply = c.call("log_meal", args(items)).await;
        let code = &reply["result"]["structuredContent"]["code"];
        assert_eq!(code, "INVALID_MEAL", "{reply}");
    }
    let unknown = json!({"recipe_id":BREAD,"portions":1});
    let reply = c.call("log_meal", args(vec![unknown])).await;
    assert_eq!(
        reply["result"]["structuredContent"],
        json!({"code":"DIARY_ERROR","message":"recipe not found"})
    );

    // Neither mixed, incomplete nor unknown fields ever lead to a form.
    for item in [
        json!({"product_id":BREAD,"amount":1,"unit":"g","portions":1}),
        json!({"product_id":BREAD,"amount":1,"unit":"g","recipe_id":CHILI}),
        json!({"product_id":BREAD,"amount":1,"unit":"g","recipe_id":CHILI,"portions":1}),
        json!({"recipe_id":CHILI,"portions":1,"unit":"g"}),
        json!({"recipe_id":CHILI,"portions":1,"product_id":null}),
        json!({"recipe_id":CHILI,"amount":1,"unit":"g"}),
        json!({"product_id":BREAD,"portions":1}),
        json!({"recipe_id":CHILI}),
        json!({"recipe_id":CHILI,"portions":"1"}),
        json!({"recipe_id":CHILI,"portions":1,"note":"x"}),
        json!({"name":"Cake"}),
        json!({"kcal":250}),
        json!({"name":null,"kcal":250}),
        json!({"name":"Cake","kcal":null}),
        json!({"name":"Cake","kcal":"250"}),
        json!({"name":"Cake","kcal":250,"protein_g":"3"}),
        json!({"name":"Cake","kcal":250,"sugar_g":3}),
        json!({"name":"Cake","nutrients":{"kcal":250}}),
        json!({"name":"Cake","kcal":250,"product_id":BREAD}),
        json!({"name":"Cake","kcal":250,"product_id":null}),
        json!({"name":"Cake","kcal":250,"portions":1}),
        json!({"name":"Cake","kcal":250,"recipe_id":CHILI,"portions":1}),
        json!({"product_id":BREAD,"amount":1,"unit":"g","name":"Bread"}),
        json!({"recipe_id":CHILI,"portions":1,"kcal":250}),
        json!({}),
        // Values in the order of the fields are not an object.
        json!([CHILI, 1]),
        json!([BREAD, 1, "g"]),
        json!(["Cake", 250]),
        json!(["Cake", 250, 3, null, null]),
        json!([{"name":"Cake","kcal":250}]),
        json!([{"recipe_id":CHILI,"portions":1}]),
        json!([]),
    ] {
        let reply = c
            .call("log_meal", args(vec![product.clone(), item.clone()]))
            .await;
        assert!(is_failure(&reply), "{item}: {reply}");
    }
    assert_eq!(c.total().await, total);
}

#[tokio::test]
async fn log_meal_schema_offers_three_separate_kinds() {
    let mut c = Client::start(true, false).await;
    c.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))
        .await;
    let list = c.read().await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let tool = tools.iter().find(|tool| tool["name"] == "log_meal");
    let input = &tool.unwrap()["inputSchema"];
    let items = &input["properties"]["items"];
    assert_eq!(
        (&items["minItems"], &items["maxItems"]),
        (&json!(1), &json!(12))
    );
    let options = input["$defs"]["Portion"]["anyOf"].as_array().unwrap();
    let fields: Vec<(Vec<_>, usize)> = options
        .iter()
        .map(|option| {
            let name = option["$ref"].as_str().unwrap().rsplit('/').next();
            let schema = &input["$defs"][name.unwrap()];
            assert_eq!(schema["additionalProperties"], false, "{schema}");
            let fields = schema["properties"].as_object().unwrap();
            let mut fields: Vec<_> = fields.keys().map(String::as_str).collect();
            fields.sort_unstable();
            (fields, schema["required"].as_array().unwrap().len())
        })
        .collect();
    assert_eq!(
        fields,
        [
            (vec!["amount", "product_id", "unit"], 3),
            (vec!["portions", "recipe_id"], 2),
            (vec!["carbs_g", "fat_g", "kcal", "name", "protein_g"], 2),
        ]
    );
    let quick = &input["$defs"]["QuickPortion"];
    assert_eq!(quick["required"], json!(["name", "kcal"]));
    let quick = &quick["properties"];
    assert_eq!(
        (&quick["name"]["minLength"], &quick["name"]["maxLength"]),
        (&json!(1), &json!(80))
    );
    for (field, max) in [
        ("kcal", 10000.0),
        ("protein_g", 1000.0),
        ("carbs_g", 1000.0),
        ("fat_g", 1000.0),
    ] {
        assert_eq!(quick[field]["minimum"].as_f64(), Some(0.0), "{quick}");
        assert_eq!(quick[field]["maximum"].as_f64(), Some(max), "{quick}");
    }
    let portions = &input["$defs"]["RecipePortion"]["properties"]["portions"];
    assert_eq!(portions["minimum"].as_f64(), Some(0.01), "{portions}");
    assert_eq!(portions["maximum"].as_f64(), Some(100.0), "{portions}");
}

// --- Quick entries ---

/// A saved or logged item as an argument for `log_meal`.
fn repeated(item: &Value) -> Value {
    match item["kind"].as_str().unwrap() {
        "product" => {
            json!({"product_id":item["product_id"],"amount":item["amount"],"unit":item["unit"]})
        }
        "recipe" => json!({"recipe_id":item["recipe_id"],"portions":item["portions"]}),
        "quick" => {
            let mut quick = item["nutrients"].clone();
            quick["name"] = item["name"].clone();
            quick
        }
        kind => panic!("{kind}"),
    }
}

#[tokio::test]
async fn saved_meal_of_every_kind_is_logged_checked_replayed_and_undone() {
    let mut c = Client::start(true, false).await;
    let saved = c
        .call("saved_foods", json!({"kind":"meals","name":"lunch box"}))
        .await;
    let saved = saved["result"]["structuredContent"]["meals"][0]["items"].clone();
    let saved = saved.as_array().unwrap();
    let kinds: Vec<_> = saved.iter().map(|item| &item["kind"]).collect();
    assert_eq!(kinds, ["product", "recipe", "quick"]);
    let items: Vec<_> = saved.iter().map(repeated).collect();

    let query = json!({"date":tomorrow(&mut c).await,"include_entries":true});
    let before = c.call("day", query.clone()).await["result"]["structuredContent"].clone();
    let id = uuid::Uuid::new_v4();
    let args = json!({"request_id":id,"date":query["date"],"meal":"lunch","items":items});
    let prompt = c.call("log_meal", args.clone()).await;
    let date = query["date"].as_str().unwrap();
    let preview = format!(
        "{date} · Lunch\n• 100 g — Vollkornbrot\n• 0.5 recipe portions — Bean chili\n\
         • 90 kcal quick entry, protein not given — Dressing\n\
         510 kcal · 18.0 g protein (incomplete)"
    );
    let expected = format!("Add these items (offline demo)?\n{preview}");
    assert_eq!(prompt["params"]["message"], expected, "{prompt}");
    let result = accept(&mut c, prompt).await;
    let receipt = json!({"request_id":id,"status":"applied"});
    assert_eq!(result["result"]["structuredContent"], receipt, "{result}");

    let logged = c.call("day", query.clone()).await["result"]["structuredContent"].clone();
    assert_eq!(logged["entries_complete"], true);
    assert_eq!(logged["consumed"]["kcal"], 510.0);
    let mut entries = logged["entries"].as_array().unwrap().clone();
    for entry in &mut entries {
        let meal = entry.as_object_mut().unwrap().remove("meal");
        assert_eq!(meal, Some(json!("lunch")));
    }
    assert_eq!(&entries, saved);

    // A retry needs no form and adds nothing. Other values are a conflict.
    let replay = c.call("log_meal", args.clone()).await;
    assert_eq!(replay["result"]["structuredContent"], receipt, "{replay}");
    for (field, value) in [
        ("kcal", json!(91)),
        ("name", json!("Dip")),
        ("fat_g", json!(0)),
    ] {
        let mut conflict = args.clone();
        conflict["items"][2][field] = value;
        let conflict = c.call("log_meal", conflict).await;
        let code = &conflict["result"]["structuredContent"]["code"];
        assert_eq!(code, "JOURNAL_ERROR", "{conflict}");
    }
    let same = c.call("day", query.clone()).await["result"]["structuredContent"].clone();
    assert_eq!(same, logged);

    // Undo has its own form, and declining it removes nothing.
    let prompt = c.call("undo", json!({"request_id":id})).await;
    let expected = format!("Remove these items (offline demo)?\n{preview}");
    assert_eq!(prompt["params"]["message"], expected, "{prompt}");
    c.send(json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"action":"decline"}}))
        .await;
    let declined = c.read().await;
    let code = &declined["result"]["structuredContent"]["code"];
    assert_eq!(code, "NOT_CONFIRMED", "{declined}");
    let same = c.call("day", query.clone()).await["result"]["structuredContent"].clone();
    assert_eq!(same, logged);

    let prompt = c.call("undo", json!({"request_id":id})).await;
    let result = accept(&mut c, prompt).await;
    let status = &result["result"]["structuredContent"]["status"];
    assert_eq!(status, "undone", "{result}");
    let after = c.call("day", query).await["result"]["structuredContent"].clone();
    assert_eq!(after, before);
    let late = c.call("log_meal", args).await;
    let status = &late["result"]["structuredContent"]["status"];
    assert_eq!(status, "undone", "{late}");
}

#[tokio::test]
async fn quick_entry_is_shown_and_logged_under_its_cleaned_name() {
    let mut c = Client::start(true, false).await;
    let query = json!({"date":tomorrow(&mut c).await,"include_entries":true});
    let args = json!({"request_id":uuid::Uuid::new_v4(),"date":query["date"],"meal":"dinner","items":[
        {"name":" Döner\r\n\u{202e}(groß)\u{7}\u{2066} <b>\t ","kcal":650.25,"protein_g":0,"carbs_g":70.125}]});
    let prompt = c.call("log_meal", args.clone()).await;
    let expected = format!(
        "Add these items (offline demo)?\n{} · Dinner\n\
         • 650.25 kcal quick entry, 0 g protein, 70.125 g carbs — Döner(groß) b\n\
         650 kcal · 0.0 g protein",
        query["date"].as_str().unwrap()
    );
    assert_eq!(prompt["params"]["message"], expected, "{prompt}");
    let result = accept(&mut c, prompt).await;
    let status = &result["result"]["structuredContent"]["status"];
    assert_eq!(status, "applied", "{result}");
    let day = c.call("day", query).await;
    assert_eq!(
        day["result"]["structuredContent"]["entries"],
        json!([{"kind":"quick","meal":"dinner","name":"Döner(groß) b",
            "nutrients":{"kcal":650.25,"protein_g":0.0,"carbs_g":70.125}}])
    );
    let replay = c.call("log_meal", args).await;
    let status = &replay["result"]["structuredContent"]["status"];
    assert_eq!(status, "applied", "{replay}");
}

#[tokio::test]
async fn quick_entry_limits_are_inclusive() {
    let mut c = Client::start(true, false).await;
    let args =
        |item: &Value| json!({"request_id":uuid::Uuid::new_v4(),"meal":"snack","items":[item]});
    for item in [
        json!({"name":"A","kcal":0}),
        // Any character that stays in the name is enough.
        json!({"name":"+","kcal":1}),
        json!({"name":"(...)","kcal":1}),
        json!({"name":"ä".repeat(80),"kcal":10000}),
        json!({"name":"Cake","kcal":1,"protein_g":0,"carbs_g":0,"fat_g":0}),
        json!({"name":"Cake","kcal":1,"protein_g":1000,"carbs_g":1000,"fat_g":1000}),
        json!({"name":"Cake","kcal":1,"protein_g":null}),
    ] {
        let prompt = c.call("log_meal", args(&item)).await;
        let message = prompt["params"]["message"].as_str().unwrap();
        let shown = format!(" — {}\n", item["name"].as_str().unwrap());
        assert!(message.contains(&shown), "{message}");
        let result = accept(&mut c, prompt).await;
        let status = &result["result"]["structuredContent"]["status"];
        assert_eq!(status, "applied", "{result}");
    }
    let total = c.total().await;
    for item in [
        json!({"name":"","kcal":1}),
        json!({"name":"   ","kcal":1}),
        json!({"name":"\n\u{202e}\u{0}","kcal":1}),
        json!({"name":" \u{2066}🍕\t ","kcal":1}),
        json!({"name":"a".repeat(81),"kcal":1}),
        // The length counts before cleaning, so nothing is cut off silently.
        json!({"name":format!("a{}", "\n".repeat(80)),"kcal":1}),
        json!({"name":"Cake","kcal":-0.01}),
        json!({"name":"Cake","kcal":10000.01}),
        json!({"name":"Cake","kcal":1,"protein_g":-0.01}),
        json!({"name":"Cake","kcal":1,"protein_g":1000.01}),
        json!({"name":"Cake","kcal":1,"carbs_g":-0.01}),
        json!({"name":"Cake","kcal":1,"carbs_g":1000.01}),
        json!({"name":"Cake","kcal":1,"fat_g":-0.01}),
        json!({"name":"Cake","kcal":1,"fat_g":1000.01}),
    ] {
        let reply = c.call("log_meal", args(&item)).await;
        let code = &reply["result"]["structuredContent"]["code"];
        assert_eq!(code, "INVALID_MEAL", "{item}: {reply}");
    }
    assert_eq!(c.total().await, total);
}

// --- Weight and training ---

/// Calls the tool and returns its structured result, which must not be a form.
async fn result_of(c: &mut Client, name: &str, args: Value) -> Value {
    let reply = c.call(name, args).await;
    assert!(reply.get("method").is_none(), "{reply}");
    reply["result"]["structuredContent"].clone()
}

/// Everything that a measurement could change on `date`.
async fn measured(c: &mut Client, date: Date) -> (Value, Value) {
    let day = json!({"date":date,"include_exercises":true});
    let period = json!({"start":date,"end":date,"include_weight":true});
    let day = result_of(c, "day", day).await;
    (day, result_of(c, "period", period).await)
}

async fn demo_today(c: &mut Client) -> Date {
    tomorrow(c).await.yesterday().unwrap()
}

#[tokio::test]
async fn weight_and_training_are_recorded_shown_replayed_and_undone() {
    let mut c = Client::start(true, false).await;
    let date = demo_today(&mut c).await.yesterday().unwrap();
    let before = measured(&mut c, date).await;
    for (kind, value, other, preview, notice) in [
        (
            "weight",
            json!({"kg":80.125}),
            json!({"kg":80}),
            format!("{date} 12:00:00\n• 80.125 kg"),
            "\nAlready recorded on this date:\n• 07:00:00 · 79.75 kg",
        ),
        (
            "training",
            json!({"name":" Row\ning\u{202e} <b>","minutes":45.5,"kcal":0}),
            json!({"name":"Rowing b","minutes":45.5,"kcal":1}),
            format!("{date} 12:00:00\n• 45.5 minutes · 0 kcal — Rowing b"),
            "\nAlready recorded on this date:\n• 08:00:00 · 40 minutes · 420 kcal — Running",
        ),
    ] {
        let id = uuid::Uuid::new_v4();
        let args = json!({"request_id":id,"date":date,kind:value});
        let prompt = c.call("track", args.clone()).await;
        let expected = format!("Record this {kind} (offline demo)?\n{preview}{notice}");
        assert_eq!(prompt["params"]["message"], expected, "{prompt}");
        let result = accept(&mut c, prompt).await;
        let receipt = json!({"request_id":id,"status":"applied"});
        assert_eq!(result["result"]["structuredContent"], receipt, "{result}");

        let recorded = measured(&mut c, date).await;
        let (mut day, mut period) = recorded.clone();
        if kind == "weight" {
            let weight = json!({"entries":[{"date":date,"weight_kg":80.125}],"change_kg":null});
            assert_eq!(period["weight"], weight);
            period["weight"] = before.1["weight"].clone();
        } else {
            let trainings = &day["exercises"]["trainings"];
            let rowing = json!({"name":"Rowing b","minutes":45.5,"kcal":0.0});
            assert_eq!(trainings.as_array().unwrap().len(), 2);
            assert_eq!(trainings[1], rowing);
            day["exercises"] = before.0["exercises"].clone();
        }
        // Totals, goals and the other kind stay as they were.
        assert_eq!((day, period), before);

        // A retry needs no form, with or without the date. Anything else is a conflict.
        let mut undated = args.clone();
        undated.as_object_mut().unwrap().remove("date");
        for retry in [&args, &undated] {
            assert_eq!(result_of(&mut c, "track", retry.clone()).await, receipt);
        }
        let mut moved = args.clone();
        moved["date"] = json!(date.yesterday().unwrap());
        let mut changed = args.clone();
        changed[kind] = other;
        for conflict in [moved, changed] {
            let conflict = result_of(&mut c, "track", conflict).await;
            assert_eq!(conflict["code"], "JOURNAL_ERROR", "{conflict}");
        }
        let mut meal = c.meal().await;
        meal["request_id"] = json!(id);
        let conflict = result_of(&mut c, "log_meal", meal).await;
        assert_eq!(conflict["code"], "JOURNAL_ERROR", "{conflict}");
        assert_eq!(measured(&mut c, date).await, recorded);

        // Undo has a form of its own, and declining it removes nothing.
        let expected = format!("Remove this {kind} (offline demo)?\n{preview}");
        let prompt = c.call("undo", json!({"request_id":id})).await;
        assert_eq!(prompt["params"]["message"], expected, "{prompt}");
        c.send(json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"action":"decline"}}))
            .await;
        assert!(is_failure(&c.read().await));
        assert_eq!(measured(&mut c, date).await, recorded);

        let prompt = c.call("undo", json!({"request_id":id})).await;
        assert_eq!(prompt["params"]["message"], expected, "{prompt}");
        let result = accept(&mut c, prompt).await;
        let status = &result["result"]["structuredContent"]["status"];
        assert_eq!(status, "undone", "{result}");
        assert_eq!(measured(&mut c, date).await, before);
        let late = result_of(&mut c, "track", args).await;
        assert_eq!(late["status"], "undone", "{late}");
    }
}

#[tokio::test]
async fn a_measurement_of_today_gets_the_local_time() {
    for name in ["Pacific/Kiritimati", "Pacific/Pago_Pago"] {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_yazio-butler"));
        cmd.env_clear()
            .env("BUTLER_TIMEZONE", name)
            .args(["serve", "--demo"]);
        let mut c = Client::connect(cmd, true).await;
        let zone = jiff::tz::TimeZone::get(name).unwrap();
        let now = || {
            let now = jiff::Timestamp::now().to_zoned_datetime(zone.clone());
            now.strftime("%Y-%m-%d %H:%M:%S").to_string()
        };
        for args in [
            json!({"request_id":uuid::Uuid::new_v4(),"weight":{"kg":80}}),
            json!({"request_id":uuid::Uuid::new_v4(),"water":{"add_ml":1}}),
        ] {
            let earliest = now();
            let prompt = c.call("track", args).await;
            let latest = now();
            let message = prompt["params"]["message"].as_str().unwrap();
            let shown = message.lines().nth(1).unwrap();
            assert!(
                earliest.as_str() <= shown && shown <= latest.as_str(),
                "{message}"
            );
            let result = accept(&mut c, prompt).await;
            let status = &result["result"]["structuredContent"]["status"];
            assert_eq!(status, "applied", "{result}");
        }
    }
}

#[tokio::test]
async fn measurements_need_an_accepted_form() {
    let mut c = Client::start(true, false).await;
    let today = demo_today(&mut c).await;
    let before = measured(&mut c, today).await;
    for mut args in [
        json!({"water":{"add_ml":250}}),
        json!({"weight":{"kg":80}}),
        json!({"training":{"name":"Rowing","minutes":30,"kcal":200}}),
    ] {
        args["request_id"] = json!(uuid::Uuid::new_v4());
        for answer in [
            json!({"action":"cancel"}),
            json!({"action":"decline"}),
            json!({"action":"accept","content":{}}),
            json!({"action":"accept","content":{"confirm":false}}),
            json!({"action":"accept","content":{"confirm":"true"}}),
        ] {
            let prompt = c.call("track", args.clone()).await;
            assert_eq!(prompt["method"], "elicitation/create", "{prompt}");
            c.send(json!({"jsonrpc":"2.0","id":prompt["id"],"result":answer}))
                .await;
            let reply = c.read().await;
            let code = &reply["result"]["structuredContent"]["code"];
            assert_eq!(code, "NOT_CONFIRMED", "{reply}");
        }
        for field in ["confirm", "confirmed"] {
            let mut forged = args.clone();
            forged[field] = json!(true);
            assert!(is_failure(&c.call("track", forged).await));
        }
    }
    assert_eq!(measured(&mut c, today).await, before);

    for args in [
        json!({"request_id":uuid::Uuid::new_v4(),"weight":{"kg":80}}),
        json!({"request_id":uuid::Uuid::new_v4(),"water":{"add_ml":1}}),
    ] {
        let mut c = Client::start(false, false).await;
        let reply = result_of(&mut c, "track", args.clone()).await;
        assert_eq!(reply["code"], "FORM_REQUIRED", "{reply}");
        let mut c = Client::start(true, true).await;
        assert!(is_failure(&c.call("track", args).await));
    }
}

#[tokio::test]
async fn measurement_limits_and_shapes_are_strict() {
    let mut c = Client::start(true, false).await;
    let today = demo_today(&mut c).await;
    let before = measured(&mut c, today).await;
    let args = |mut value: Value| {
        value["request_id"] = json!(uuid::Uuid::new_v4());
        value
    };
    let training = |name: &str, minutes: f64, kcal: f64| json!({"training":{"name":name,"minutes":minutes,"kcal":kcal}});
    for value in [
        json!({"water":{"add_ml":1}}),
        json!({"water":{"add_ml":5000}}),
        json!({"weight":{"kg":20}}),
        json!({"weight":{"kg":500}}),
        json!({"date":null,"weight":{"kg":80}}),
        json!({"date":"2020-02-29","weight":{"kg":80}}),
        training("A", 1.0, 0.0),
        training(&"ä".repeat(80), 1440.0, 10000.0),
    ] {
        let prompt = c.call("track", args(value)).await;
        assert_eq!(prompt["method"], "elicitation/create", "{prompt}");
        c.send(json!({"jsonrpc":"2.0","id":prompt["id"],"result":{"action":"decline"}}))
            .await;
        c.read().await;
    }
    for value in [
        json!({"water":{"add_ml":0}}),
        json!({"water":{"add_ml":5001}}),
        json!({"date":today.tomorrow().unwrap(),"water":{"add_ml":250}}),
        json!({"weight":{"kg":70},"water":{"add_ml":250}}),
        json!({"training":{"name":"Run","minutes":5,"kcal":10},"water":{"add_ml":250}}),
        json!({"weight":{"kg":19.99}}),
        json!({"weight":{"kg":500.01}}),
        json!({"weight":{"kg":-80}}),
        json!({"date":today.tomorrow().unwrap(),"weight":{"kg":80}}),
        training("Rowing", 0.99, 0.0),
        training("Rowing", 1440.01, 0.0),
        training("Rowing", 30.0, -0.01),
        training("Rowing", 30.0, 10000.01),
        training("", 30.0, 200.0),
        training("\n\u{202e} ", 30.0, 200.0),
        training(&"a".repeat(81), 30.0, 200.0),
        json!({}),
        json!({"weight":{"kg":80},"training":{"name":"Rowing","minutes":30,"kcal":200}}),
    ] {
        let reply = result_of(&mut c, "track", args(value.clone())).await;
        assert_eq!(reply["code"], "INVALID_MEASUREMENT", "{value}: {reply}");
    }
    for value in [
        json!({"weight":80}),
        json!({"weight":[80]}),
        json!({"weight":[{"kg":80}]}),
        json!({"weight":null}),
        json!({"weight":{}}),
        json!({"weight":{"kg":null}}),
        json!({"weight":{"kg":"80"}}),
        json!({"weight":{"kg":80,"minutes":30}}),
        json!({"weight":{"kg":80},"training":null}),
        json!({"weight":{"kg":80},"kcal":200}),
        json!({"training":["Rowing",30,200]}),
        // Without calories YAZIO would store zero.
        json!({"training":{"name":"Rowing","minutes":30}}),
        json!({"training":{"name":"Rowing","minutes":30,"kcal":null}}),
        json!({"training":{"minutes":30,"kcal":200}}),
        json!({"training":{"name":"Rowing","minutes":30,"kcal":200,"steps":1}}),
        json!({"water":{"ml":250}}),
        json!({"water":{"add_ml":-1}}),
        json!({"water":{"add_ml":0.5}}),
        json!({"water":{"add_ml":250,"after_ml":750}}),
        json!({"water":null}),
        json!({"water":[250]}),
        json!({"steps":1000}),
        json!({"date":"29.02.2020","weight":{"kg":80}}),
        json!({"date":"2020-02-29T04:05","weight":{"kg":80}}),
        json!({"date":"0000-01-01","weight":{"kg":80}}),
    ] {
        let reply = c.call("track", args(value.clone())).await;
        assert!(is_failure(&reply), "{value}: {reply}");
    }
    let reply = c.call("track", json!({"weight":{"kg":80}})).await;
    assert!(is_failure(&reply), "{reply}");
    assert_eq!(measured(&mut c, today).await, before);
}

#[tokio::test]
async fn track_schema_offers_weight_training_and_water() {
    let mut c = Client::start(true, false).await;
    c.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))
        .await;
    let list = c.read().await;
    let tools = list["result"]["tools"].as_array().unwrap();
    let tool = tools.iter().find(|tool| tool["name"] == "track").unwrap();
    assert_eq!(tool["annotations"]["readOnlyHint"], false);
    assert_eq!(tool["annotations"]["destructiveHint"], false);
    let input = &tool["inputSchema"];
    assert_eq!(input["additionalProperties"], false, "{input}");
    assert_eq!(input["required"], json!(["request_id"]), "{input}");
    let fields = input["properties"].as_object().unwrap();
    let mut fields: Vec<_> = fields.keys().map(String::as_str).collect();
    fields.sort_unstable();
    assert_eq!(
        fields,
        ["date", "request_id", "training", "water", "weight"]
    );
    assert_eq!(
        input["oneOf"],
        json!([{"required":["weight"]},{"required":["training"]},{"required":["water"]}])
    );
    assert_eq!(input["properties"]["weight"]["$ref"], "#/$defs/WeightInput");
    assert_eq!(
        input["properties"]["training"]["$ref"],
        "#/$defs/TrainingInput"
    );
    assert_eq!(input["properties"]["water"]["$ref"], "#/$defs/WaterInput");
    let water = &input["$defs"]["WaterInput"];
    assert_eq!(water["required"], json!(["add_ml"]));
    assert_eq!(water["properties"]["add_ml"]["type"], "integer");
    let weight = &input["$defs"]["WeightInput"];
    let training = &input["$defs"]["TrainingInput"];
    assert_eq!(weight["required"], json!(["kg"]), "{input}");
    let required = json!(["name", "minutes", "kcal"]);
    assert_eq!(training["required"], required, "{input}");
    for (schema, field, min, max) in [
        (weight, "kg", 20.0, 500.0),
        (water, "add_ml", 1.0, 5000.0),
        (training, "minutes", 1.0, 1440.0),
        (training, "kcal", 0.0, 10000.0),
    ] {
        assert_eq!(schema["additionalProperties"], false, "{schema}");
        let range = &schema["properties"][field];
        assert_eq!(range["minimum"].as_f64(), Some(min), "{range}");
        assert_eq!(range["maximum"].as_f64(), Some(max), "{range}");
    }
    let name = &training["properties"]["name"];
    assert_eq!(
        (&name["minLength"], &name["maxLength"]),
        (&json!(1), &json!(80))
    );
}

#[tokio::test]
async fn water_tracks_a_daily_total_and_undo_restores_the_previewed_value() {
    let mut c = Client::start(true, false).await;
    let date = demo_today(&mut c).await.yesterday().unwrap();
    let day = json!({"date":date});
    let id = uuid::Uuid::new_v4();
    let args = json!({"request_id":id,"date":date,"water":{"add_ml":250}});
    let form = c.call("track", args.clone()).await;
    assert_eq!(
        form["params"]["message"],
        format!("Add water (offline demo)?\n{date} 23:59:59\n• 0 ml → 250 ml (+250 ml)"),
        "{form}"
    );
    let result = accept(&mut c, form).await;
    assert_eq!(
        result["result"]["structuredContent"]["status"], "applied",
        "{result}"
    );
    assert_eq!(
        result_of(&mut c, "track", args.clone()).await["status"],
        "applied"
    );
    assert_eq!(result_of(&mut c, "day", day.clone()).await["water_ml"], 250);
    let undated = json!({"request_id":id,"water":{"add_ml":250}});
    assert_eq!(
        result_of(&mut c, "track", undated).await["status"],
        "applied"
    );
    for conflict in [
        json!({"request_id":id,"water":{"add_ml":251}}),
        json!({"request_id":id,"date":date.yesterday().unwrap(),"water":{"add_ml":250}}),
        json!({"request_id":id,"weight":{"kg":80}}),
        json!({"request_id":id,"training":{"name":"Run","minutes":5,"kcal":10}}),
    ] {
        assert_eq!(
            result_of(&mut c, "track", conflict).await["code"],
            "JOURNAL_ERROR"
        );
    }
    let mut meal = c.meal().await;
    meal["request_id"] = json!(id);
    assert_eq!(
        result_of(&mut c, "log_meal", meal).await["code"],
        "JOURNAL_ERROR"
    );
    let undo = json!({"request_id":id});
    let form = c.call("undo", undo.clone()).await;
    c.send(json!({"jsonrpc":"2.0","id":form["id"],"result":{"action":"decline"}}))
        .await;
    assert!(is_failure(&c.read().await));
    assert_eq!(result_of(&mut c, "day", day.clone()).await["water_ml"], 250);
    let form = c.call("undo", undo.clone()).await;
    assert_eq!(
        form["params"]["message"],
        format!("Restore water total (offline demo)?\n{date} 23:59:59\n• 250 ml → 0 ml (-250 ml)"),
        "{form}"
    );
    let result = accept(&mut c, form).await;
    assert_eq!(
        result["result"]["structuredContent"]["status"], "undone",
        "{result}"
    );
    assert_eq!(result_of(&mut c, "day", day).await["water_ml"], 0);
    assert_eq!(result_of(&mut c, "track", args).await["status"], "undone");
    assert_eq!(result_of(&mut c, "undo", undo).await["status"], "undone");
}

// --- Journal upgrade ---

/// The exact schema of version 1.
const JOURNAL_V1: &str = "
    CREATE TABLE requests (
        id TEXT PRIMARY KEY,
        settled INTEGER NOT NULL DEFAULT 0,
        undo INTEGER NOT NULL DEFAULT 0
    ) STRICT;
    CREATE TABLE entries (
        id TEXT PRIMARY KEY,
        request_id TEXT NOT NULL REFERENCES requests(id),
        position INTEGER NOT NULL,
        product_id TEXT NOT NULL,
        amount REAL NOT NULL,
        meal TEXT NOT NULL,
        date TEXT NOT NULL,
        seen INTEGER NOT NULL DEFAULT 0,
        UNIQUE (request_id, position)
    ) STRICT;
    PRAGMA user_version = 1;
    INSERT INTO requests VALUES ('request-1', 0, 0), ('request-2', 0, 2);
    INSERT INTO entries VALUES
        ('entry-1', 'request-1', 0, 'product-1', 0.30000000000000004, 'lunch', '2026-01-14', 1),
        ('entry-2', 'request-1', 1, 'product-2', 50.0, 'lunch', '2026-01-14', 0),
        ('entry-3', 'request-2', 0, 'product-1', 20.0, 'snack', '2026-01-15', 1);";

/// The exact schema of version 2 with the same requests.
const JOURNAL_V2: &str = concat!(
    include_str!("fixtures/journal-v2.sql"),
    "
    INSERT INTO requests VALUES ('request-1', 0, 0), ('request-2', 0, 2);
    INSERT INTO entries (id, request_id, position, kind, food_id, quantity, meal, date, seen) VALUES
        ('entry-1', 'request-1', 0, 'product', 'product-1', 0.3, 'lunch', '2026-01-14', 1),
        ('entry-2', 'request-1', 1, 'product', 'product-2', 50.0, 'lunch', '2026-01-14', 0),
        ('entry-3', 'request-2', 0, 'product', 'product-1', 20.0, 'snack', '2026-01-15', 1);"
);

/// Starts live servers on one old journal. Listing tools never contacts YAZIO.
#[tokio::test]
async fn processes_starting_together_upgrade_the_journal_once() {
    use sha2::{Digest, Sha256};

    // SQLite counts schema changes, so a second upgrade would show up in the counter.
    let mut counters = Vec::new();
    for (old, processes) in [
        (JOURNAL_V1, 1),
        (JOURNAL_V1, 2),
        (JOURNAL_V2, 1),
        (JOURNAL_V2, 2),
    ] {
        let state = tempfile::tempdir().unwrap();
        let dir = state.path().join("yazio-butler");
        std::fs::create_dir(&dir).unwrap();
        let hash: String = Sha256::digest("user@example.org")
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        let db = rusqlite::Connection::open(dir.join(format!("{hash}.sqlite3"))).unwrap();
        db.execute_batch(old).unwrap();

        // Every process has to wait for this lock, so none can upgrade before all have started.
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        let starts: Vec<_> = (0..processes)
            .map(|_| {
                let mut cmd = live();
                cmd.arg("--allow-writes")
                    .env("XDG_STATE_HOME", state.path())
                    .env("YAZIO_CLIENT_ID", CLIENT_ID)
                    .env("YAZIO_CLIENT_SECRET", CLIENT_SECRET);
                tokio::spawn(Client::connect(cmd, true))
            })
            .collect();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(starts.iter().all(|start| !start.is_finished()));
        db.execute_batch("COMMIT").unwrap();
        for start in starts {
            let mut c = start.await.unwrap();
            c.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))
                .await;
            let list = c.read().await;
            assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 8);
        }

        let number = |sql: &str| db.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
        assert_eq!(number("PRAGMA user_version"), 3);
        assert_eq!(number("SELECT count(*) FROM requests"), 2);
        assert_eq!(number("SELECT count(*) FROM entries"), 3);
        assert_eq!(
            number("SELECT count(*) FROM entries WHERE kind = 'product'"),
            3
        );
        assert_eq!(number("SELECT sum(seen) FROM entries"), 2);
        counters.push(number("PRAGMA schema_version"));
    }
    assert_eq!(counters[0], counters[1]);
    assert_eq!(counters[2], counters[3]);
}

// --- Configuration ---

const BUNDLED: bool = option_env!("BUTLER_DEFAULT_CLIENT_ID").is_some();
const PASSWORD: &str = "private-password";
const CLIENT_ID: &str = "private-id";
const CLIENT_SECRET: &str = "private-secret";

fn live() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_yazio-butler"));
    cmd.env_clear()
        .arg("serve")
        .env("YAZIO_USERNAME", "user@example.org")
        .env("YAZIO_PASSWORD", PASSWORD);
    cmd
}

fn assert_private(stderr: &str) {
    let bundled = [
        option_env!("BUTLER_DEFAULT_CLIENT_ID"),
        option_env!("BUTLER_DEFAULT_CLIENT_SECRET"),
    ];
    for value in [PASSWORD, CLIENT_ID, CLIENT_SECRET, "user@example.org"]
        .into_iter()
        .chain(bundled.into_iter().flatten())
    {
        assert!(!stderr.contains(value), "stderr exposes a credential");
    }
}

/// Initialization and tools/list never log in, so this makes no network request.
async fn assert_starts_read_only(mut cmd: Command) {
    cmd.stderr(Stdio::piped());
    let mut c = Client::connect(cmd, true).await;
    c.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))
        .await;
    let list = c.read().await;
    let mut names: Vec<_> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        ["day", "find_food", "period", "recent_foods", "saved_foods"]
    );
    // Closes stdin, which ends the session.
    let output = timeout(Duration::from_secs(5), c.child.wait_with_output())
        .await
        .unwrap()
        .unwrap();
    assert!(output.status.success());
    assert_private(&String::from_utf8(output.stderr).unwrap());
}

async fn startup_error(mut cmd: Command) -> String {
    cmd.stdin(Stdio::null()).kill_on_drop(true);
    let output = timeout(Duration::from_secs(5), cmd.output())
        .await
        .unwrap()
        .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    let error = String::from_utf8(output.stderr).unwrap();
    assert_private(&error);
    error
}

#[tokio::test]
async fn complete_override_starts_read_only() {
    let mut cmd = live();
    cmd.env("YAZIO_CLIENT_ID", CLIENT_ID)
        .env("YAZIO_CLIENT_SECRET", CLIENT_SECRET);
    assert_starts_read_only(cmd).await;
}

#[tokio::test]
async fn email_and_password_suffice_only_with_a_bundled_client() {
    if BUNDLED {
        assert_starts_read_only(live()).await;
    } else {
        let error = startup_error(live()).await;
        for hint in [
            "scripts/build-live.py",
            "YAZIO_CLIENT_ID",
            "YAZIO_CLIENT_SECRET",
        ] {
            assert!(error.contains(hint), "{error}");
        }
    }
}

#[tokio::test]
async fn invalid_overrides_never_fall_back_to_the_bundled_client() {
    for (id, secret) in [
        (Some(CLIENT_ID), None),
        (None, Some(CLIENT_SECRET)),
        (Some(CLIENT_ID), Some(" ")),
        (Some(""), Some(CLIENT_SECRET)),
        (Some(""), Some("")),
    ] {
        let mut cmd = live();
        for (name, value) in [("YAZIO_CLIENT_ID", id), ("YAZIO_CLIENT_SECRET", secret)] {
            if let Some(value) = value {
                cmd.env(name, value);
            }
        }
        let error = startup_error(cmd).await;
        assert!(
            error.contains("Set both YAZIO_CLIENT_ID and YAZIO_CLIENT_SECRET"),
            "{error}"
        );
    }
}

#[tokio::test]
async fn email_and_password_are_always_required() {
    for name in ["YAZIO_USERNAME", "YAZIO_PASSWORD"] {
        for value in [None, Some(" ")] {
            let mut cmd = live();
            cmd.env("YAZIO_CLIENT_ID", CLIENT_ID)
                .env("YAZIO_CLIENT_SECRET", CLIENT_SECRET)
                .env_remove(name);
            if let Some(value) = value {
                cmd.env(name, value);
            }
            let error = startup_error(cmd).await;
            assert!(error.contains(&format!("Set {name}")), "{error}");
        }
    }
}
