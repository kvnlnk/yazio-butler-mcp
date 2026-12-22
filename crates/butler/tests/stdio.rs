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
        description.contains("log_meal cannot write recipe or quick items yet"),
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
        assert_eq!(tools.len(), if read_only { 5 } else { 7 });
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
    for name in ["day", "log_meal"] {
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
