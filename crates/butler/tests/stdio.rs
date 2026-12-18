//! Exercise the real executable, including the server-to-client confirmation.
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
        cmd.args(["serve", "--demo"])
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true);
        if read_only {
            cmd.arg("--read-only");
        }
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
async fn unsupported_client_and_read_only_mode_cannot_write() {
    for read_only in [true, false] {
        let mut c = Client::start(false, read_only).await;
        c.send(json!({"jsonrpc":"2.0","id":3,"method":"tools/list"}))
            .await;
        let list = c.read().await;
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), if read_only { 2 } else { 4 });
        assert!(list.to_string().len() < 12000);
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
    let required = |schema: &Value| {
        schema["required"]
            .as_array()
            .is_some_and(|fields| fields.contains(&json!("date")))
    };
    for name in ["day", "log_meal"] {
        let input = schema(name, "inputSchema");
        let date = &input["properties"]["date"];
        assert_eq!(date["type"], json!(["string", "null"]), "{input}");
        assert_eq!(date["format"], "date", "{input}");
        assert!(!required(&input), "{input}");
    }
    let output = schema("day", "outputSchema");
    assert_eq!(
        output["properties"]["date"],
        json!({"type":"string","format":"date"})
    );
    assert!(required(&output), "{output}");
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
