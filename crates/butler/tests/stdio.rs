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
    assert_eq!(names, ["day", "find_food"]);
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
