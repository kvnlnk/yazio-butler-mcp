//! Exercises the adapter against a local mock server; nothing here reaches YAZIO.
use std::collections::HashSet;
use std::time::Duration;

use butler_core::exercise::{Activity, Exercise, Exercises};
use butler_core::intake::{Intake, IntakeKind, Intakes, Nutrients};
use butler_core::period::{DayStatus, Period, PeriodError, review};
use butler_core::recent::{MAX_FOODS, RecentFood, RecentFoods};
use butler_core::saved::{MAX_SAVED, SavedFoods, SavedKind, SavedMeal, SavedRecipe};
use butler_core::track::{Kind, Measurement, Measurements, Value as Measured};
use butler_core::{Diary, DiaryError, Entries, Entry, Item, Meal, Nutrition, Unit};
use jiff::civil::Date;
use serde_json::{Value, json};
use uuid::Uuid;
use wiremock::matchers::{
    body_json, body_partial_json, header, method, path, path_regex, query_param,
};
use wiremock::{Mock, MockServer, ResponseTemplate};

use super::{MAX_BATCH, MAX_SEARCH_RESULTS, Yazio};

const PRODUCT: Uuid = Uuid::from_u128(0x10);
const ENTRY: Uuid = Uuid::from_u128(0x20);

fn date() -> Date {
    Date::new(2026, 12, 17).unwrap()
}

fn entry(id: u128) -> Entry {
    Entry {
        id: Uuid::from_u128(id),
        item: product_item(150.0),
        meal: Meal::Lunch,
        date: date(),
    }
}

fn product_item(amount: f64) -> Item {
    Item::Product {
        product_id: PRODUCT,
        amount,
    }
}

fn recipe_item(portions: f64) -> Item {
    Item::Recipe {
        recipe_id: RECIPE,
        portions,
    }
}

fn quick_item(name: &str, kcal: f64, macros: [Option<f64>; 3]) -> Item {
    let [protein_g, carbs_g, fat_g] = macros;
    Item::Quick {
        name: name.into(),
        kcal,
        protein_g,
        carbs_g,
        fat_g,
    }
}

fn client(server: &MockServer) -> Yazio {
    Yazio::with_base_url(
        &server.uri(),
        "user@example.com".into(),
        "hunter2".into(),
        "client-id".into(),
        "client-secret".into(),
        "DE".into(),
        "de_DE".into(),
    )
    .unwrap()
}

fn token(n: u32, expires_in: u64) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "token_type": "bearer",
        "access_token": format!("access-{n}"),
        "refresh_token": format!("refresh-{n}"),
        "expires_in": expires_in,
    }))
}

async fn mock_grant(server: &MockServer, grant: Value, response: ResponseTemplate, calls: u64) {
    Mock::given(method("POST"))
        .and(path("/v15/oauth/token"))
        .and(body_partial_json(grant))
        .respond_with(response)
        .expect(calls)
        .mount(server)
        .await;
}

async fn signed_in() -> (MockServer, Yazio) {
    let server = MockServer::start().await;
    mock_login(&server).await;
    let yazio = client(&server);
    (server, yazio)
}

async fn mock_login(server: &MockServer) {
    Mock::given(path("/v15/oauth/token"))
        .respond_with(token(1, 3600))
        .mount(server)
        .await;
}

async fn mock_get(server: &MockServer, route: &str, body: Value) {
    Mock::given(method("GET"))
        .and(path(format!("/v15{route}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(server)
        .await;
}

async fn mock_status(server: &MockServer, verb: &str, status: u16, calls: u64) {
    Mock::given(method(verb))
        .and(path("/v15/user/consumed-items"))
        .respond_with(ResponseTemplate::new(status).set_body_string("hunter2"))
        .expect(calls)
        .mount(server)
        .await;
}

fn no_items() -> Value {
    json!({"products": [], "recipe_portions": [], "simple_products": []})
}

fn nutrients(kcal: f64, protein: f64, carbs: f64, fat: f64) -> Value {
    json!({
        "energy.energy": kcal,
        "nutrient.protein": protein,
        "nutrient.carb": carbs,
        "nutrient.fat": fat,
    })
}

fn hit(n: u128) -> Value {
    json!({
        "product_id": Uuid::from_u128(n),
        "name": "Skyr",
        "producer": "Dairy",
        "base_unit": "g",
        "nutrients": nutrients(0.5, 0.25, 0.125, 0.0),
        "score": 1,
    })
}

fn summary() -> Value {
    let meal = json!({"energy_goal": 500, "nutrients": nutrients(100.0, 10.0, 20.0, 5.0)});
    json!({
        "water_intake": 750,
        "goals": nutrients(2000.0, 120.0, 200.0, 70.0),
        "meals": {"breakfast": meal, "lunch": meal, "dinner": meal, "snack": meal},
    })
}

// --- Configuration ---

#[test]
fn rejects_invalid_configuration() {
    let build = |values: [&str; 6]| {
        let [user, password, id, secret, country, locale] = values.map(String::from);
        Yazio::new(user, password, id, secret, country, locale)
    };
    let valid = ["user", "password", "id", "secret", "DE", "de_DE"];
    assert!(build(valid).is_ok());

    for (index, value) in [
        (0, ""),
        (1, " "),
        (2, ""),
        (3, ""),
        (4, "Germany"),
        (4, "de"),
        (5, "de-DE"),
        (5, "german"),
        (5, "de_DE,en_US"),
    ] {
        let mut values = valid;
        values[index] = value;
        assert_eq!(
            build(values).unwrap_err(),
            DiaryError::Rejected,
            "{index}: {value:?}"
        );
    }
}

#[tokio::test]
async fn debug_output_hides_credentials_and_tokens() {
    let (server, yazio) = signed_in().await;
    mock_get(&server, "/user/consumed-items", no_items()).await;
    yazio.entries(date()).await.unwrap();

    let debug = format!("{yazio:?}");
    for secret in [
        "user@example.com",
        "hunter2",
        "client-id",
        "client-secret",
        "access-1",
        "refresh-1",
    ] {
        assert!(!debug.contains(secret), "leaked {secret}");
    }
}

// --- Authentication ---

#[tokio::test]
async fn concurrent_requests_share_one_password_login() {
    let server = MockServer::start().await;
    let login = json!({
        "grant_type": "password",
        "username": "user@example.com",
        "password": "hunter2",
        "client_id": "client-id",
        "client_secret": "client-secret",
    });
    mock_grant(&server, login, token(1, 3600), 1).await;
    Mock::given(header("authorization", "Bearer access-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(no_items()))
        .expect(3)
        .mount(&server)
        .await;

    let yazio = client(&server);
    let (a, b, c) = tokio::join!(
        yazio.entries(date()),
        yazio.entries(date()),
        yazio.entries(date())
    );
    assert!(a.is_ok() && b.is_ok() && c.is_ok());
}

#[tokio::test]
async fn expired_token_is_refreshed() {
    let server = MockServer::start().await;
    mock_grant(&server, json!({"grant_type": "password"}), token(1, 1), 1).await;
    mock_grant(
        &server,
        json!({"grant_type": "refresh_token", "refresh_token": "refresh-1"}),
        token(2, 3600),
        1,
    )
    .await;
    mock_get(&server, "/user/consumed-items", no_items()).await;

    let yazio = client(&server);
    for _ in 0..3 {
        yazio.entries(date()).await.unwrap();
    }
}

#[tokio::test]
async fn rejected_refresh_falls_back_to_password() {
    let server = MockServer::start().await;
    mock_grant(&server, json!({"grant_type": "password"}), token(1, 1), 2).await;
    mock_grant(
        &server,
        json!({"grant_type": "refresh_token"}),
        ResponseTemplate::new(400),
        1,
    )
    .await;
    mock_get(&server, "/user/consumed-items", no_items()).await;

    let yazio = client(&server);
    yazio.entries(date()).await.unwrap();
    yazio.entries(date()).await.unwrap();
}

#[tokio::test]
async fn unavailable_refresh_does_not_resend_the_password() {
    let server = MockServer::start().await;
    mock_grant(&server, json!({"grant_type": "password"}), token(1, 1), 1).await;
    mock_grant(
        &server,
        json!({"grant_type": "refresh_token"}),
        ResponseTemplate::new(503),
        1,
    )
    .await;
    mock_get(&server, "/user/consumed-items", no_items()).await;

    let yazio = client(&server);
    yazio.entries(date()).await.unwrap();
    assert_eq!(yazio.entries(date()).await, Err(DiaryError::Unavailable));
}

#[tokio::test]
async fn wrong_password_is_an_authentication_error() {
    let server = MockServer::start().await;
    mock_grant(&server, json!({}), ResponseTemplate::new(400), 1).await;
    assert_eq!(
        client(&server).day(date()).await,
        Err(DiaryError::Authentication)
    );
}

#[tokio::test]
async fn malformed_tokens_are_rejected() {
    for (field, value) in [
        ("access_token", json!("")),
        ("access_token", json!("line\nbreak")),
        ("token_type", json!("mac")),
        ("expires_in", json!(0)),
        ("refresh_token", json!(null)),
    ] {
        let server = MockServer::start().await;
        let mut body = json!({
            "token_type": "bearer", "access_token": "a", "refresh_token": "r", "expires_in": 3600,
        });
        body[field] = value;
        mock_grant(
            &server,
            json!({}),
            ResponseTemplate::new(200).set_body_json(body),
            1,
        )
        .await;
        assert_eq!(
            client(&server).day(date()).await,
            Err(DiaryError::InvalidResponse),
            "{field}"
        );
    }
}

#[tokio::test]
async fn revoked_token_is_renewed_once_for_reads() {
    let server = MockServer::start().await;
    mock_grant(
        &server,
        json!({"grant_type": "password"}),
        token(1, 3600),
        1,
    )
    .await;
    mock_grant(
        &server,
        json!({"grant_type": "refresh_token"}),
        token(2, 3600),
        1,
    )
    .await;
    mock_status(&server, "GET", 401, 2).await;
    assert_eq!(
        client(&server).entries(date()).await,
        Err(DiaryError::Authentication)
    );
}

#[tokio::test]
async fn read_succeeds_with_the_renewed_token() {
    let server = MockServer::start().await;
    mock_grant(
        &server,
        json!({"grant_type": "password"}),
        token(1, 3600),
        1,
    )
    .await;
    mock_grant(
        &server,
        json!({"grant_type": "refresh_token"}),
        token(2, 3600),
        1,
    )
    .await;
    Mock::given(header("authorization", "Bearer access-1"))
        .respond_with(ResponseTemplate::new(401))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(header("authorization", "Bearer access-2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(no_items()))
        .expect(1)
        .mount(&server)
        .await;
    let entries = client(&server).entries(date()).await.unwrap();
    assert_eq!(entries.rows, []);
}

// --- Reads ---

#[tokio::test]
async fn day_sums_meals_and_keeps_goals_and_water() {
    let (server, yazio) = signed_in().await;
    Mock::given(method("GET"))
        .and(path("/v15/user/widgets/daily-summary"))
        .and(query_param("date", "2026-12-17"))
        .respond_with(ResponseTemplate::new(200).set_body_json(summary()))
        .mount(&server)
        .await;

    let day = yazio.day(date()).await.unwrap();
    assert_eq!(day.date, date());
    assert_eq!(
        day.consumed,
        Nutrition {
            kcal: 400.0,
            protein_g: 40.0,
            carbs_g: 80.0,
            fat_g: 20.0
        }
    );
    assert_eq!(
        day.goal,
        Some(Nutrition {
            kcal: 2000.0,
            protein_g: 120.0,
            carbs_g: 200.0,
            fat_g: 70.0
        })
    );
    assert_eq!(day.water_ml, Some(750));
}

#[tokio::test]
async fn missing_endpoint_is_not_a_missing_product() {
    let (_server, yazio) = signed_in().await;
    assert_eq!(
        yazio.day(date()).await,
        Err(DiaryError::RejectedStatus(404))
    );
}

#[tokio::test]
async fn day_allows_missing_goals_and_water_but_not_bad_numbers() {
    let (server, yazio) = signed_in().await;
    let mut body = summary();
    body["goals"] = Value::Null;
    body["water_intake"] = Value::Null;
    mock_get(&server, "/user/widgets/daily-summary", body).await;
    let day = yazio.day(date()).await.unwrap();
    assert_eq!((day.goal, day.water_ml), (None, None));

    for (pointer, value) in [
        ("/water_intake", json!(-1)),
        ("/goals/energy.energy", json!(-1)),
        ("/meals/lunch/nutrients/nutrient.fat", json!("many")),
        ("/meals", json!({})),
    ] {
        let (server, yazio) = signed_in().await;
        let mut body = summary();
        *body.pointer_mut(pointer).unwrap() = value;
        mock_get(&server, "/user/widgets/daily-summary", body).await;
        assert_eq!(
            yazio.day(date()).await,
            Err(DiaryError::InvalidResponse),
            "{pointer}"
        );
    }
}

fn daily_row(date: &str) -> Value {
    json!({
        "date": date, "energy": 1800.0, "carb": 200.0, "protein": 130.0, "fat": 50.0,
        "energy_goal": 2100.0,
    })
}

#[tokio::test]
async fn period_review_sends_two_data_requests() {
    let (server, yazio) = signed_in().await;
    Mock::given(method("GET"))
        .and(path("/v15/user/consumed-items/nutrients-daily"))
        .and(query_param("start", "2026-12-15"))
        .and(query_param("end", "2026-12-17"))
        .respond_with(
            ResponseTemplate::new(200)
                .set_body_json(json!([daily_row("2026-12-15"), daily_row("2026-12-17"),])),
        )
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v15/user/widgets/daily-summary"))
        .and(query_param("date", "2026-12-17"))
        .respond_with(ResponseTemplate::new(200).set_body_json(summary()))
        .expect(1)
        .mount(&server)
        .await;

    let start = Date::new(2026, 12, 15).unwrap();
    let period = review(&yazio, start, date(), date(), false).await.unwrap();
    assert_eq!(period.weight, None);
    let statuses: Vec<_> = period.days.iter().map(|day| day.status).collect();
    assert_eq!(
        statuses,
        [DayStatus::Logged, DayStatus::Missing, DayStatus::InProgress]
    );
    assert_eq!(
        period.days[0].consumed,
        Some(Nutrition {
            kcal: 1800.0,
            protein_g: 130.0,
            carbs_g: 200.0,
            fat_g: 50.0
        })
    );
    assert_eq!(period.days[0].kcal_goal, Some(2100.0));
    assert_eq!(period.protein_goal_g, Some(120.0));
    assert_eq!(period.summary.protein_goal_days, Some(1));

    let requests = server.received_requests().await.unwrap();
    let data = requests
        .iter()
        .filter(|request| request.url.path() != "/v15/oauth/token");
    assert_eq!(data.count(), 2);
}

#[tokio::test]
async fn invalid_periods_never_reach_the_network() {
    let server = MockServer::start().await;
    let yazio = client(&server);
    let today = date();
    let day = |month, day| Date::new(2026, month, day).unwrap();
    for (start, end, error) in [
        (today, day(12, 16), PeriodError::Reversed),
        (today, day(12, 18), PeriodError::FutureEnd),
        (day(11, 16), today, PeriodError::TooLong),
        (
            Date::MIN,
            Date::MIN,
            PeriodError::Diary(DiaryError::Rejected),
        ),
    ] {
        let result = review(&yazio, start, end, today, true).await;
        assert_eq!(result, Err(error));
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn period_rejects_malformed_rows() {
    let row = |field: &str, value: Value| {
        let mut row = daily_row("2026-12-16");
        row[field] = value;
        json!([row])
    };
    for body in [
        json!([daily_row("2026-12-16"), daily_row("2026-12-16")]),
        json!([daily_row("2026-12-14")]),
        json!([daily_row("2026-12-18")]),
        row("date", json!("2026-12-16 00:00:00")),
        row("date", json!("yesterday")),
        row("energy", json!(-1)),
        row("protein", json!("many")),
        row("fat", Value::Null),
        row("energy_goal", json!(-1)),
        json!({}),
    ] {
        let (server, yazio) = signed_in().await;
        mock_get(
            &server,
            "/user/consumed-items/nutrients-daily",
            body.clone(),
        )
        .await;
        let start = Date::new(2026, 12, 15).unwrap();
        assert_eq!(
            review(&yazio, start, date(), date(), false).await,
            Err(PeriodError::Diary(DiaryError::InvalidResponse)),
            "{body}"
        );
    }
}

const WEIGHT: &str = "/user/bodyvalues/weight";

/// Reviews 2026-12-15 to 2026-12-17 with a working diary and this weight response.
async fn review_weight(weight: ResponseTemplate) -> (Result<Period, PeriodError>, Vec<String>) {
    let (server, yazio) = signed_in().await;
    mock_get(&server, "/user/consumed-items/nutrients-daily", json!([])).await;
    mock_get(&server, "/user/widgets/daily-summary", summary()).await;
    Mock::given(method("GET"))
        .and(path(format!("/v15{WEIGHT}")))
        .and(query_param("start", "2026-12-15"))
        .and(query_param("end", "2026-12-17"))
        .respond_with(weight)
        .mount(&server)
        .await;
    let start = Date::new(2026, 12, 15).unwrap();
    let result = review(&yazio, start, date(), date(), true).await;
    (result, data_requests(&server).await)
}

#[tokio::test]
async fn period_weight_costs_one_more_data_request() {
    let rows = json!([
        {"id": ENTRY, "date": "2026-12-17 07:00:00", "value": 79.5},
        {"id": ENTRY, "date": "2026-12-15 21:30:01", "value": 80},
        {"id": ENTRY, "date": "2026-12-15 21:30:00", "value": 82.5},
    ]);
    let response = ResponseTemplate::new(200).set_body_json(rows);
    let (period, requests) = review_weight(response).await;
    let weight = period.unwrap().weight.unwrap();
    let entries: Vec<_> = weight
        .entries
        .iter()
        .map(|entry| (entry.date.day(), entry.weight_kg))
        .collect();
    assert_eq!(entries, [(15, 80.0), (17, 79.5)]);
    assert_eq!(weight.change_kg, Some(-0.5));
    assert_eq!(requests.len(), 3);
    let weight_path = format!("/v15{WEIGHT}");
    let weight_requests = requests.iter().filter(|path| **path == weight_path);
    assert_eq!(weight_requests.count(), 1);
}

#[tokio::test]
async fn period_rejects_malformed_weight_rows() {
    let row = |date: Value, value: Value| json!([{"date": date, "value": value}]);
    let at = || json!("2026-12-16 07:00:00");
    for body in [
        row(json!("2026-12-14 23:59:59"), json!(80)),
        row(json!("2026-12-18 00:00:00"), json!(80)),
        row(json!("2026-12-16"), json!(80)),
        row(json!("yesterday"), json!(80)),
        row(Value::Null, json!(80)),
        row(at(), json!(19.9)),
        row(at(), json!(500.1)),
        row(at(), json!("80")),
        row(at(), Value::Null),
        json!({}),
    ] {
        let response = ResponseTemplate::new(200).set_body_json(&body);
        let (result, _) = review_weight(response).await;
        let error = PeriodError::Diary(DiaryError::InvalidResponse);
        assert_eq!(result, Err(error), "{body}");
    }
}

#[tokio::test]
async fn unreadable_weight_fails_the_whole_period() {
    for (status, error) in [
        (401, DiaryError::Authentication),
        (404, DiaryError::RejectedStatus(404)),
        (500, DiaryError::Unavailable),
    ] {
        let (result, _) = review_weight(ResponseTemplate::new(status)).await;
        assert_eq!(result, Err(PeriodError::Diary(error)));
    }
}

const EXERCISES: &str = "/user/exercises";

fn exercises_body() -> Value {
    json!({
        "training": [{"id": ENTRY, "name": "Cycling", "duration": 30, "energy": 240.5}],
        "custom_training": [{"id": ENTRY, "name": " Gardening ", "duration": 45, "energy": 180}],
        "activity": {"steps": 6500, "energy": 210.5},
    })
}

/// Reads the exercises of 2026-12-17 and checks that this takes one request.
async fn read_exercises(body: &Value) -> Result<Exercises, DiaryError> {
    let (server, yazio) = signed_in().await;
    Mock::given(method("GET"))
        .and(path(format!("/v15{EXERCISES}")))
        .and(query_param("date", "2026-12-17"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    let result = yazio.exercises(date()).await;
    assert_eq!(
        data_requests(&server).await,
        [format!("/v15{EXERCISES}")],
        "{body}"
    );
    result
}

#[tokio::test]
async fn exercises_list_both_kinds_and_the_activity() {
    let training = |name: &str, minutes, kcal| Exercise {
        name: name.into(),
        minutes,
        kcal,
    };
    let expected = Exercises {
        trainings: vec![
            training("Cycling", 30.0, 240.5),
            training("Gardening", 45.0, 180.0),
        ],
        activity: Some(Activity {
            steps: Some(6500),
            kcal: Some(210.5),
        }),
    };
    assert_eq!(read_exercises(&exercises_body()).await, Ok(expected));
}

#[tokio::test]
async fn exercises_allow_empty_lists_and_missing_activity() {
    let empty = json!({"training": [], "custom_training": []});
    let with_activity = |activity: Value| {
        let mut body = empty.clone();
        body["activity"] = activity;
        body
    };
    let steps_only = Activity {
        steps: Some(12),
        kcal: None,
    };
    let kcal_only = Activity {
        steps: None,
        kcal: Some(3.0),
    };
    for (body, activity) in [
        (empty.clone(), None),
        (with_activity(Value::Null), None),
        (with_activity(json!({})), None),
        (with_activity(json!({"steps": 12})), Some(steps_only)),
        (
            with_activity(json!({"steps": null, "energy": 3})),
            Some(kcal_only),
        ),
    ] {
        let expected = Exercises {
            trainings: vec![],
            activity,
        };
        assert_eq!(read_exercises(&body).await, Ok(expected), "{body}");
    }
}

#[tokio::test]
async fn exercises_reject_malformed_responses() {
    let mut bodies = vec![json!([]), json!({})];
    for (pointer, value) in [
        ("/training", Value::Null),
        ("/custom_training", json!("none")),
        ("/training/0/name", json!("  ")),
        ("/custom_training/0/name", Value::Null),
        ("/training/0/duration", json!(-1)),
        ("/training/0/duration", json!("30")),
        // Longer than a day, so probably not minutes.
        ("/custom_training/0/duration", json!(1441)),
        ("/custom_training/0/energy", json!(-1)),
        ("/training/0/energy", Value::Null),
        ("/activity", json!("none")),
        ("/activity/steps", json!(-1)),
        ("/activity/energy", json!(-1)),
    ] {
        let mut body = exercises_body();
        *body.pointer_mut(pointer).unwrap() = value;
        bodies.push(body);
    }
    // A missing list could hide trainings.
    for list in ["training", "custom_training"] {
        let mut body = exercises_body();
        body.as_object_mut().unwrap().remove(list);
        bodies.push(body);
    }
    for body in bodies {
        let result = read_exercises(&body).await;
        assert_eq!(result, Err(DiaryError::InvalidResponse), "{body}");
    }
}

#[tokio::test]
async fn unreadable_exercises_are_an_error() {
    for (status, error) in [
        (401, DiaryError::Authentication),
        (404, DiaryError::RejectedStatus(404)),
        (500, DiaryError::Unavailable),
    ] {
        let (server, yazio) = signed_in().await;
        Mock::given(path(format!("/v15{EXERCISES}")))
            .respond_with(ResponseTemplate::new(status))
            .mount(&server)
            .await;
        assert_eq!(yazio.exercises(date()).await, Err(error));
    }
}

/// The server reads `day`, `intakes` and `exercises` one after the other.
#[tokio::test]
async fn exercises_add_one_request_and_leave_day_and_intakes_unchanged() {
    let (server, yazio) = signed_in().await;
    mock_get(&server, "/user/widgets/daily-summary", summary()).await;
    mock_get(&server, "/user/consumed-items", no_items()).await;
    mock_get(&server, EXERCISES, exercises_body()).await;
    let before = yazio.day(date()).await.unwrap();
    yazio.intakes(date()).await.unwrap();
    let without = data_requests(&server).await;
    assert_eq!(without.len(), 2);
    assert!(!without.contains(&format!("/v15{EXERCISES}")));

    yazio.exercises(date()).await.unwrap();
    assert_eq!(data_requests(&server).await.len(), 3);
    assert_eq!(yazio.day(date()).await, Ok(before));
}

#[tokio::test]
async fn product_converts_per_unit_values_to_per_100() {
    let (server, yazio) = signed_in().await;
    let body = json!({
        "name": "Oat drink", "producer": "", "base_unit": "ml",
        "nutrients": nutrients(0.5, 0.25, 0.125, 0.0),
    });
    mock_get(&server, &format!("/products/{PRODUCT}"), body).await;

    let product = yazio.product(PRODUCT).await.unwrap();
    assert_eq!(product.id, PRODUCT);
    assert_eq!(product.brand, None);
    assert_eq!(product.unit, Unit::Ml);
    assert_eq!(
        product.per_100,
        Nutrition {
            kcal: 50.0,
            protein_g: 25.0,
            carbs_g: 12.5,
            fat_g: 0.0
        }
    );
}

#[tokio::test]
async fn product_reports_missing_and_malformed_records() {
    let (_server, yazio) = signed_in().await;
    assert_eq!(yazio.product(PRODUCT).await, Err(DiaryError::NotFound));

    for (field, value) in [
        ("name", json!("  ")),
        ("base_unit", json!("oz")),
        ("nutrients", nutrients(-1.0, 0.0, 0.0, 0.0)),
        // Looks like a value per 100 g, which would be scaled a second time.
        ("nutrients", nutrients(370.0, 13.0, 59.0, 7.0)),
    ] {
        let (server, yazio) = signed_in().await;
        let mut body = hit(1);
        body[field] = value;
        mock_get(&server, &format!("/products/{PRODUCT}"), body).await;
        assert_eq!(
            yazio.product(PRODUCT).await,
            Err(DiaryError::InvalidResponse),
            "{field}"
        );
    }
}

#[tokio::test]
async fn search_sends_region_and_caps_results() {
    let (server, yazio) = signed_in().await;
    let hits: Vec<_> = (1..=MAX_SEARCH_RESULTS as u128 + 5).map(hit).collect();
    Mock::given(method("GET"))
        .and(path("/v15/products/search"))
        .and(query_param("query", "skyr & müsli"))
        .and(query_param("countries", "DE"))
        .and(query_param("locales", "de_DE"))
        .and(query_param("sex", "male"))
        .respond_with(ResponseTemplate::new(200).set_body_json(hits))
        .expect(1)
        .mount(&server)
        .await;

    let products = yazio.search("  skyr & müsli ").await.unwrap();
    assert_eq!(products.len(), MAX_SEARCH_RESULTS);
    assert_eq!(products[0].id, Uuid::from_u128(1));
    assert_eq!(products[0].brand.as_deref(), Some("Dairy"));
    assert_eq!(products[0].per_100.kcal, 50.0);
}

#[tokio::test]
async fn refused_search_reports_only_the_http_status() {
    let (server, yazio) = signed_in().await;
    Mock::given(path("/v15/products/search"))
        .respond_with(ResponseTemplate::new(422).set_body_string("hunter2 skyr"))
        .expect(1)
        .mount(&server)
        .await;

    let error = yazio.search("skyr").await.unwrap_err();
    assert_eq!(error, DiaryError::RejectedStatus(422));
    assert_eq!(error.to_string(), "request rejected (HTTP 422)");
}

#[tokio::test]
async fn search_skips_bad_hits_unless_all_are_bad() {
    let mut bad = hit(1);
    bad["base_unit"] = json!("oz");

    let (server, yazio) = signed_in().await;
    mock_get(&server, "/products/search", json!([bad, hit(2)])).await;
    let products = yazio.search("skyr").await.unwrap();
    assert_eq!(
        products.iter().map(|p| p.id).collect::<Vec<_>>(),
        [Uuid::from_u128(2)]
    );

    let (server, yazio) = signed_in().await;
    mock_get(&server, "/products/search", json!([bad])).await;
    assert_eq!(yazio.search("skyr").await, Err(DiaryError::InvalidResponse));

    let (server, yazio) = signed_in().await;
    mock_get(&server, "/products/search", json!([])).await;
    assert_eq!(yazio.search("skyr").await, Ok(vec![]));
}

#[tokio::test]
async fn entries_returns_products_and_recipes() {
    let (server, yazio) = signed_in().await;
    let portions = Uuid::from_u128(0x21);
    let body = json!({
        "products": [{
            "id": ENTRY, "product_id": PRODUCT, "date": "2026-12-17 12:30:00",
            "daytime": "snack", "amount": 42.5, "serving": null, "serving_quantity": null,
        }],
        "recipe_portions": [{"id": "r"}, {
            "id": portions, "recipe_id": RECIPE, "date": "2026-12-17 00:00:00",
            "daytime": "dinner", "portion_count": 1.5,
        }],
        "simple_products": [{"id": "s"}],
    });
    mock_get(&server, "/user/consumed-items", body).await;
    let row = |id, item, meal| Entry {
        id,
        item,
        meal,
        date: date(),
    };
    let expected = Entries {
        rows: vec![
            row(ENTRY, product_item(42.5), Meal::Snack),
            row(portions, recipe_item(1.5), Meal::Dinner),
        ],
        other_ids: vec![],
        retimed_ids: vec![],
        complete: true,
    };
    assert_eq!(yazio.entries(date()).await, Ok(expected));
}

/// Butler always writes midnight. Entries made in the app have other times and stay readable, but
/// an own recipe at another time was changed. The time of a product has never been compared.
#[tokio::test]
async fn recipes_at_another_time_than_written_are_marked() {
    for (time, retimed) in [
        ("00:00:00", false),
        ("00:00:01", true),
        ("15:30:00", true),
        ("23:59:59", true),
    ] {
        let mut portions = eaten_recipe(1.5);
        portions["date"] = json!(format!("2026-12-17 {time}"));
        let mut product = eaten_product(150.0);
        product["id"] = json!(Uuid::from_u128(1));
        product["date"] = portions["date"].clone();
        let mut foreign = portions.clone();
        foreign["id"] = json!(Uuid::from_u128(2));
        foreign["date"] = json!("2026-12-17 08:15:00");

        let (server, yazio) = signed_in().await;
        let body = items(json!([product]), json!([portions, foreign]), json!([]));
        mock_get(&server, "/user/consumed-items", body).await;
        let entries = yazio.entries(date()).await.unwrap();
        let read: Vec<_> = entries.rows.iter().map(|row| row.item.clone()).collect();
        let all = [product_item(150.0), recipe_item(1.5), recipe_item(1.5)];
        assert_eq!(read, all, "{time}");
        assert!(entries.other_ids.is_empty() && entries.complete);
        let mut expected = vec![Uuid::from_u128(2)];
        if retimed {
            expected.insert(0, ENTRY);
        }
        assert_eq!(entries.retimed_ids, expected, "{time}");
    }
}

/// Someone else's unreadable row blocks nothing, but an own one is never taken for absent.
#[tokio::test]
async fn unreadable_recipes_and_quick_entries_are_listed_by_id() {
    let mut own = entry(ENTRY.as_u128());
    let foreign = [entry(1), entry(2)];
    let changed = |field: &str, value: Value| {
        let mut row = eaten_recipe(1.5);
        row[field] = value;
        items(json!([]), json!([row]), json!([]))
    };
    let quick = |field: &str, value: Value| {
        let mut row = eaten(json!({"name": "Cake", "nutrients": {"energy.energy": 250.0}}));
        row[field] = value;
        items(json!([]), json!([]), json!([row]))
    };
    for body in [
        changed("date", json!("2026-12-18 00:00:00")),
        changed("date", json!("yesterday")),
        changed("daytime", json!("brunch")),
        changed("portion_count", json!(-1)),
        changed("portion_count", json!("1")),
        changed("portion_count", Value::Null),
        changed("recipe_id", json!("not-a-uuid")),
        items(json!([]), json!([{"id": ENTRY}]), json!([])),
        quick("date", json!("2026-12-18 00:00:00")),
        quick("date", Value::Null),
        quick("daytime", json!("brunch")),
        quick("name", Value::Null),
        quick("name", json!(7)),
        quick("nutrients", Value::Null),
        quick("nutrients", json!({"nutrient.protein": 1.0})),
        quick("nutrients", json!({"energy.energy": "250"})),
        items(json!([]), json!([]), json!([{"id": ENTRY}])),
    ] {
        let (server, yazio) = signed_in().await;
        mock_get(&server, "/user/consumed-items", body.clone()).await;
        let entries = yazio.entries(date()).await.unwrap();
        assert_eq!(entries.rows, [], "{body}");
        assert_eq!(entries.other_ids, [ENTRY], "{body}");
        assert!(entries.complete);
        assert_eq!(entries.verify(&foreign), Ok(()));
        for item in [
            product_item(150.0),
            recipe_item(1.5),
            quick_item("Cake", 250.0, [None; 3]),
        ] {
            own.item = item;
            let error = Err(DiaryError::InvalidResponse);
            assert_eq!(entries.verify([&own]), error, "{body}");
        }
    }

    // Rows without a usable ID belong to nobody known.
    let rows = json!(["?", null, {}, {"id": null}, {"id": 7}]);
    let (server, yazio) = signed_in().await;
    let body = items(json!([]), rows.clone(), rows);
    mock_get(&server, "/user/consumed-items", body).await;
    let entries = yazio.entries(date()).await.unwrap();
    assert!(entries.rows.is_empty() && entries.other_ids.is_empty() && entries.complete);
}

#[tokio::test]
async fn a_missing_recipe_or_quick_list_is_incomplete_but_products_stay_readable() {
    let complete = items(json!([eaten_product(1.0)]), json!([]), json!([]));
    for key in ["recipe_portions", "simple_products"] {
        for value in [None, Some(Value::Null), Some(json!({"0": {}}))] {
            let mut body = complete.clone();
            match value {
                Some(value) => body[key] = value,
                None => assert!(body.as_object_mut().unwrap().remove(key).is_some()),
            }
            let (server, yazio) = signed_in().await;
            mock_get(&server, "/user/consumed-items", body).await;
            let entries = yazio.entries(date()).await.unwrap();
            assert!(!entries.complete, "{key}");
            assert_eq!(entries.rows.len(), 1);
        }
    }
}

#[tokio::test]
async fn recipe_keeps_its_nutrients_per_portion() {
    let (server, yazio) = signed_in().await;
    let route = format!("/recipes/{RECIPE}");
    mock_get(&server, &route, recipe()).await;
    let chili = yazio.recipe(RECIPE).await.unwrap();
    assert_eq!((chili.id, chili.name.as_str()), (RECIPE, "Chili"));
    let expected = Nutrition {
        kcal: 400.0,
        protein_g: 30.0,
        carbs_g: 40.0,
        fat_g: 10.0,
    };
    assert_eq!(chili.per_portion, expected);

    let (_server, yazio) = signed_in().await;
    assert_eq!(yazio.recipe(RECIPE).await, Err(DiaryError::RecipeNotFound));
    for (field, value) in [
        ("name", json!("  ")),
        ("name", Value::Null),
        ("nutrients", nutrients(-1.0, 0.0, 0.0, 0.0)),
        // A preview without all values would be wrong.
        ("nutrients", json!({"energy.energy": 400.0})),
    ] {
        let (server, yazio) = signed_in().await;
        let mut body = recipe();
        body[field] = value;
        mock_get(&server, &route, body).await;
        let error = Err(DiaryError::InvalidResponse);
        assert_eq!(yazio.recipe(RECIPE).await, error, "{field}");
    }
}

#[tokio::test]
async fn entries_rejects_malformed_records() {
    for (field, value) in [
        ("date", json!("2026-12-18 00:00:00")),
        ("date", json!("yesterday")),
        ("amount", json!(-1)),
        ("daytime", json!("brunch")),
        ("id", json!("not-a-uuid")),
    ] {
        let (server, yazio) = signed_in().await;
        let mut item = json!({
            "id": ENTRY, "product_id": PRODUCT, "date": "2026-12-17 12:30:00",
            "daytime": "snack", "amount": 1,
        });
        item[field] = value;
        mock_get(&server, "/user/consumed-items", json!({"products": [item]})).await;
        assert_eq!(
            yazio.entries(date()).await,
            Err(DiaryError::InvalidResponse),
            "{field}"
        );
    }
}

// --- Intakes ---

const RECIPE: Uuid = Uuid::from_u128(0x30);

fn eaten(details: Value) -> Value {
    let mut item = json!({"id": ENTRY, "date": "2026-12-17 08:00:00", "daytime": "breakfast"});
    let fields = item.as_object_mut().unwrap();
    fields.extend(details.as_object().unwrap().clone());
    item
}

fn eaten_product(amount: f64) -> Value {
    eaten(json!({"product_id": PRODUCT, "amount": amount}))
}

fn eaten_recipe(portions: f64) -> Value {
    eaten(json!({"recipe_id": RECIPE, "portion_count": portions}))
}

fn items(products: Value, recipes: Value, quick: Value) -> Value {
    json!({"products": products, "recipe_portions": recipes, "simple_products": quick})
}

fn recipe() -> Value {
    json!({"name": "Chili", "nutrients": nutrients(400.0, 30.0, 40.0, 10.0)})
}

/// Reads one day whose only row has the given details.
async fn only_intake(items: Value, detail_route: &str, detail: Value) -> (bool, Intake) {
    let (server, yazio) = signed_in().await;
    mock_get(&server, "/user/consumed-items", items).await;
    mock_get(&server, detail_route, detail).await;
    let Intakes {
        complete,
        mut entries,
    } = yazio.intakes(date()).await.unwrap();
    assert_eq!(entries.len(), 1);
    (complete, entries.remove(0))
}

#[tokio::test]
async fn intakes_cover_every_kind_and_load_each_detail_once() {
    let (server, yazio) = signed_in().await;
    let quick = [
        eaten(json!({"name": "Cake", "nutrients": {"energy.energy": 250.0}})),
        eaten(json!({"name": "Shake", "nutrients": nutrients(100.0, 20.0, 4.0, 1.0)})),
    ];
    let body = items(
        json!([eaten_product(200.0), eaten_product(50.0)]),
        json!([eaten_recipe(1.5), eaten_recipe(1.0)]),
        json!(quick),
    );
    Mock::given(path("/v15/user/consumed-items"))
        .and(query_param("date", "2026-12-17"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .expect(1)
        .mount(&server)
        .await;
    for (route, body) in [
        (format!("/v15/products/{PRODUCT}"), hit(1)),
        (format!("/v15/recipes/{RECIPE}"), recipe()),
    ] {
        Mock::given(path(route))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .expect(1)
            .mount(&server)
            .await;
    }

    let intakes = yazio.intakes(date()).await.unwrap();
    assert!(intakes.complete);
    let row = |kind, name: &str, [kcal, protein_g, carbs_g, fat_g]: [f64; 4]| Intake {
        meal: Some(Meal::Breakfast),
        name: Some(name.into()),
        nutrients: Nutrients {
            kcal: Some(kcal),
            protein_g: Some(protein_g),
            carbs_g: Some(carbs_g),
            fat_g: Some(fat_g),
        },
        ..Intake::new(kind)
    };
    let product = |amount, nutrients| Intake {
        brand: Some("Dairy".into()),
        product_id: Some(PRODUCT),
        unit: Some(Unit::G),
        amount: Some(amount),
        ..row(IntakeKind::Product, "Skyr", nutrients)
    };
    let recipe = |portions, nutrients| Intake {
        recipe_id: Some(RECIPE),
        portions: Some(portions),
        ..row(IntakeKind::Recipe, "Chili", nutrients)
    };
    let kcal_only = Intake {
        nutrients: Nutrients {
            kcal: Some(250.0),
            ..Default::default()
        },
        ..row(IntakeKind::Quick, "Cake", [0.0; 4])
    };
    assert_eq!(
        intakes.entries,
        [
            product(200.0, [100.0, 50.0, 25.0, 0.0]),
            product(50.0, [25.0, 12.5, 6.25, 0.0]),
            recipe(1.5, [600.0, 45.0, 60.0, 15.0]),
            recipe(1.0, [400.0, 30.0, 40.0, 10.0]),
            kcal_only,
            row(IntakeKind::Quick, "Shake", [100.0, 20.0, 4.0, 1.0]),
        ]
    );
}

#[tokio::test]
async fn failed_details_leave_incomplete_rows_and_are_not_requested_again() {
    for status in [403, 404, 429, 500] {
        let (server, yazio) = signed_in().await;
        let body = items(
            json!([eaten_product(200.0), eaten_product(50.0)]),
            json!([eaten_recipe(1.5), eaten_recipe(1.0)]),
            json!([]),
        );
        mock_get(&server, "/user/consumed-items", body).await;
        for route in [
            format!("/v15/products/{PRODUCT}"),
            format!("/v15/recipes/{RECIPE}"),
        ] {
            Mock::given(path(route))
                .respond_with(ResponseTemplate::new(status))
                .expect(1)
                .mount(&server)
                .await;
        }
        let intakes = yazio.intakes(date()).await.unwrap();
        assert!(!intakes.complete);
        assert_eq!(intakes.entries.len(), 4);
        let product = Intake {
            meal: Some(Meal::Breakfast),
            product_id: Some(PRODUCT),
            amount: Some(200.0),
            ..Intake::new(IntakeKind::Product)
        };
        let recipe = Intake {
            meal: Some(Meal::Breakfast),
            recipe_id: Some(RECIPE),
            portions: Some(1.5),
            ..Intake::new(IntakeKind::Recipe)
        };
        assert_eq!(intakes.entries[0], product, "{status}");
        assert_eq!(intakes.entries[2], recipe, "{status}");
    }
}

#[tokio::test]
async fn unauthorized_details_abort_the_whole_read() {
    for (body, route) in [
        (
            items(json!([eaten_product(1.0)]), json!([]), json!([])),
            format!("/v15/products/{PRODUCT}"),
        ),
        (
            items(json!([]), json!([eaten_recipe(1.0)]), json!([])),
            format!("/v15/recipes/{RECIPE}"),
        ),
    ] {
        let (server, yazio) = signed_in().await;
        mock_get(&server, "/user/consumed-items", body).await;
        // The existing renewal after a 401 asks a second time.
        Mock::given(path(route))
            .respond_with(ResponseTemplate::new(401))
            .expect(2)
            .mount(&server)
            .await;
        assert_eq!(yazio.intakes(date()).await, Err(DiaryError::Authentication));
    }
}

#[tokio::test]
async fn an_unreadable_item_list_is_an_error() {
    for (status, error) in [
        (401, DiaryError::Authentication),
        (404, DiaryError::RejectedStatus(404)),
        (500, DiaryError::Unavailable),
    ] {
        let (server, yazio) = signed_in().await;
        Mock::given(path("/v15/user/consumed-items"))
            .respond_with(ResponseTemplate::new(status))
            .mount(&server)
            .await;
        assert_eq!(yazio.intakes(date()).await, Err(error));
    }
    for body in [json!([]), json!({}), json!({"products": "none"})] {
        let (server, yazio) = signed_in().await;
        mock_get(&server, "/user/consumed-items", body).await;
        assert_eq!(
            yazio.intakes(date()).await,
            Err(DiaryError::InvalidResponse)
        );
    }
    // A single missing list could hide rows.
    let (server, yazio) = signed_in().await;
    mock_get(&server, "/user/consumed-items", json!({"products": []})).await;
    let intakes = yazio.intakes(date()).await.unwrap();
    assert!(!intakes.complete && intakes.entries.is_empty());
}

#[tokio::test]
async fn malformed_items_keep_their_readable_fields() {
    let route = format!("/products/{PRODUCT}");
    for (field, value) in [
        ("date", json!("2026-12-18 00:00:00")),
        ("date", json!("yesterday")),
        ("daytime", json!("brunch")),
        ("amount", json!(-1)),
        ("amount", Value::Null),
        ("product_id", json!("not-a-uuid")),
        ("product_id", json!(Uuid::nil())),
    ] {
        let mut item = eaten_product(100.0);
        item[field] = value;
        let body = items(json!([item]), json!([]), json!([]));
        let (complete, row) = only_intake(body, &route, hit(1)).await;
        assert!(!complete, "{field}");
        // Without a valid date the meal is unknown too.
        let meal = !["date", "daytime"].contains(&field);
        assert_eq!(row.meal.is_some(), meal, "{field}");
        assert_eq!(row.amount.is_some(), field != "amount");
        assert_eq!(row.product_id.is_some(), field != "product_id");
        assert_eq!(row.name.is_some(), field != "product_id");
        let scaled = !["amount", "product_id"].contains(&field);
        assert_eq!(row.nutrients.kcal, scaled.then_some(50.0), "{field}");
    }

    let body = items(json!(["?"]), json!([]), json!([]));
    let (complete, row) = only_intake(body, &route, hit(1)).await;
    assert!(!complete);
    assert_eq!(row, Intake::new(IntakeKind::Product));
}

#[tokio::test]
async fn malformed_details_hide_only_what_is_unreadable() {
    let product = || items(json!([eaten_product(100.0)]), json!([]), json!([]));
    let route = format!("/products/{PRODUCT}");

    let mut detail = hit(1);
    detail["base_unit"] = json!("oz");
    detail["nutrients"]["nutrient.fat"] = json!("many");
    detail["nutrients"]["nutrient.carb"] = Value::Null;
    let (complete, row) = only_intake(product(), &route, detail).await;
    assert!(!complete);
    assert_eq!((row.name.as_deref(), row.unit), (Some("Skyr"), None));
    let expected = Nutrients {
        kcal: Some(50.0),
        protein_g: Some(25.0),
        ..Default::default()
    };
    assert_eq!(row.nutrients, expected);

    // One value per 100 g makes the basis of all of them doubtful.
    let mut detail = hit(1);
    detail["nutrients"] = nutrients(370.0, 1.0, 1.0, 1.0);
    let (complete, row) = only_intake(product(), &route, detail).await;
    assert!(!complete);
    assert_eq!(row.nutrients, Nutrients::default());

    // Only the brand may be absent.
    for (field, still_complete) in [("producer", true), ("name", false), ("nutrients", false)] {
        let mut detail = hit(1);
        detail[field] = Value::Null;
        let (complete, _) = only_intake(product(), &route, detail).await;
        assert_eq!(complete, still_complete, "{field}");
    }

    let mut quick = eaten(json!({"name": "Cake", "nutrients": nutrients(9.0, 1.0, 1.0, 1.0)}));
    quick["nutrients"]["nutrient.protein"] = json!(-1);
    let body = items(json!([]), json!([]), json!([quick]));
    let (complete, row) = only_intake(body, &route, hit(1)).await;
    assert!(!complete);
    assert_eq!(
        (row.nutrients.kcal, row.nutrients.protein_g),
        (Some(9.0), None)
    );
}

// --- Recent foods ---

const LATEST: &str = "/user/consumed-items/latest";

fn latest(product: u128, amount: f64, daytime: &str, date: &str) -> Value {
    json!({
        "id": ENTRY, "type": "product", "product_id": Uuid::from_u128(product),
        "date": date, "daytime": daytime, "amount": amount,
        "serving": null, "serving_quantity": null,
    })
}

fn product_route(n: u128) -> String {
    format!("/products/{}", Uuid::from_u128(n))
}

/// Paths of all requests except logins.
async fn data_requests(server: &MockServer) -> Vec<String> {
    let requests = server.received_requests().await.unwrap();
    let paths = requests.iter().map(|request| request.url.path().to_owned());
    paths.filter(|path| path != "/v15/oauth/token").collect()
}

fn product_ids(recent: &RecentFoods) -> Vec<u128> {
    let ids = recent.products.iter().map(|row| row.product.id.as_u128());
    ids.collect()
}

#[tokio::test]
async fn recent_foods_need_16_requests_first_and_one_when_repeated() {
    let (server, yazio) = signed_in().await;
    let rows: Vec<_> = (0..100)
        .map(|n| latest(n % 20 + 1, 50.0, "dinner", "2026-12-17 19:00:00"))
        .collect();
    Mock::given(method("GET"))
        .and(path(format!("/v15{LATEST}")))
        .and(query_param("limit", "100"))
        .respond_with(ResponseTemplate::new(200).set_body_json(rows))
        .expect(2)
        .mount(&server)
        .await;
    for n in 1..=20 {
        mock_get(&server, &product_route(n), hit(n)).await;
    }

    let first = yazio.recent_foods(Some(Meal::Dinner)).await.unwrap();
    assert!(first.complete);
    assert_eq!(first.products.len(), MAX_FOODS);
    assert_eq!(data_requests(&server).await.len(), 16);
    let second = yazio.recent_foods(Some(Meal::Dinner)).await.unwrap();
    assert_eq!(second, first);
    assert_eq!(data_requests(&server).await.len(), 17);

    // Previews and undo still resolve products with fresh reads.
    yazio.product(Uuid::from_u128(1)).await.unwrap();
    assert_eq!(data_requests(&server).await.len(), 18);
}

#[tokio::test]
async fn concurrent_recent_foods_load_each_product_once() {
    let (server, yazio) = signed_in().await;
    let rows = json!([latest(1, 50.0, "dinner", "2026-12-17 19:00:00")]);
    mock_get(&server, LATEST, rows).await;
    mock_get(&server, &product_route(1), hit(1)).await;
    let (a, b) = tokio::join!(yazio.recent_foods(None), yazio.recent_foods(None));
    assert_eq!(a.unwrap(), b.unwrap());
    assert_eq!(data_requests(&server).await.len(), 3);
}

#[tokio::test]
async fn recent_foods_filter_the_meal_before_ranking_and_loading() {
    let (server, yazio) = signed_in().await;
    let rows = json!([
        latest(1, 500.0, "lunch", "2026-12-17 12:00:00"),
        latest(3, 30.0, "lunch", "2026-12-16 12:00:00"),
        latest(1, 400.0, "lunch", "2026-12-15 12:00:00"),
        latest(2, 42.5, "dinner", "2026-12-14 19:00:00"),
        latest(1, 10.0, "dinner", "2026-12-13 19:00:00"),
        latest(2, 20.0, "dinner", "2026-12-12 19:00:00"),
    ]);
    mock_get(&server, LATEST, rows).await;
    for n in [1, 2, 3] {
        mock_get(&server, &product_route(n), hit(n)).await;
    }
    mock_get(&server, "/products/search", json!([hit(2)])).await;

    let dinner = yazio.recent_foods(Some(Meal::Dinner)).await.unwrap();
    assert_eq!(product_ids(&dinner), [2, 1]);
    let expected = RecentFood {
        // Same format and values as a search result.
        product: yazio.search("skyr").await.unwrap().remove(0),
        last_amount: 42.5,
        last_logged: Date::new(2026, 12, 14).unwrap(),
        times_logged: 2,
    };
    assert_eq!(dinner.products[0], expected);
    let requests = data_requests(&server).await;
    assert!(!requests.contains(&format!("/v15{}", product_route(3))));

    let all = yazio.recent_foods(None).await.unwrap();
    assert_eq!(product_ids(&all), [1, 2, 3]);
}

#[tokio::test]
async fn recent_foods_skip_recipes_quick_entries_and_unknown_types() {
    let other = |kind: &str| {
        let mut row = latest(9, 1.0, "dinner", "2026-12-17 19:00:00");
        row["type"] = json!(kind);
        row
    };
    let skipped = [
        json!({"type": "recipe_portion", "recipe_id": RECIPE, "portion_count": 1}),
        json!({"type": "simple_product", "name": "Cake"}),
        json!({"type": "hologram", "date": 7}),
        other("recipe_portion"),
        other("hologram"),
    ];
    let mut mixed = skipped.to_vec();
    mixed.push(latest(1, 50.0, "dinner", "2026-12-17 19:00:00"));
    for (rows, expected) in [
        (mixed, vec![1]),
        (skipped.to_vec(), vec![]),
        (vec![], vec![]),
    ] {
        let (server, yazio) = signed_in().await;
        mock_get(&server, LATEST, json!(rows)).await;
        mock_get(&server, &product_route(1), hit(1)).await;
        let recent = yazio.recent_foods(None).await.unwrap();
        assert!(recent.complete);
        assert_eq!(product_ids(&recent), expected);
        // Skipped rows never cost a request.
        assert_eq!(data_requests(&server).await.len(), 1 + expected.len());
    }
}

#[tokio::test]
async fn recent_foods_skip_recipes_and_quick_entries_without_a_type() {
    let quick = json!({"name": "Cake", "nutrients": {"energy.energy": 250.0}});
    for row in [eaten_recipe(1.5), eaten(quick)] {
        for (rows, expected) in [
            (json!([row]), vec![]),
            (
                json!([row, latest(1, 50.0, "dinner", "2026-12-17 19:00:00")]),
                vec![1],
            ),
        ] {
            let (server, yazio) = signed_in().await;
            mock_get(&server, LATEST, rows).await;
            mock_get(&server, &product_route(1), hit(1)).await;
            let recent = yazio.recent_foods(None).await.unwrap();
            assert!(recent.complete, "{row}");
            assert_eq!(product_ids(&recent), expected, "{row}");
            assert_eq!(data_requests(&server).await.len(), 1 + expected.len());
        }
    }
}

#[tokio::test]
async fn recent_foods_report_unreadable_rows_unless_all_are_unreadable() {
    let good = || latest(1, 50.0, "dinner", "2026-12-17 19:00:00");
    let mut bad = vec![
        json!("?"),
        json!({"type": 7}),
        // Without a type, a row must look like a recipe or a quick entry and not like a product.
        eaten(json!({})),
        eaten(json!({"recipe_id": RECIPE})),
        eaten(json!({"name": "Cake"})),
        eaten(json!({"product_id": "?", "name": "Skyr", "nutrients": {}})),
        eaten(json!({"type": 7, "recipe_id": RECIPE, "portion_count": 1})),
    ];
    for (field, value) in [
        ("product_id", json!("not-a-uuid")),
        ("product_id", json!(Uuid::nil())),
        ("amount", json!(-1)),
        ("amount", Value::Null),
        ("date", json!("yesterday")),
        ("daytime", json!("brunch")),
        ("type", Value::Null),
    ] {
        let mut row = good();
        row[field] = value;
        bad.push(row);
    }
    for row in bad {
        let (server, yazio) = signed_in().await;
        mock_get(&server, LATEST, json!([row, good()])).await;
        mock_get(&server, &product_route(1), hit(1)).await;
        let recent = yazio.recent_foods(None).await.unwrap();
        assert!(!recent.complete, "{row}");
        assert_eq!(product_ids(&recent), [1], "{row}");
        assert_eq!(recent.products[0].times_logged, 1, "{row}");

        let (server, yazio) = signed_in().await;
        mock_get(&server, LATEST, json!([row])).await;
        let result = yazio.recent_foods(None).await;
        assert_eq!(result, Err(DiaryError::InvalidResponse), "{row}");
    }
}

#[tokio::test]
async fn recent_foods_leave_out_failed_products_and_try_them_again_next_time() {
    let mut malformed = hit(1);
    malformed["nutrients"] = nutrients(370.0, 13.0, 59.0, 7.0);
    for failure in [
        ResponseTemplate::new(404),
        ResponseTemplate::new(429),
        ResponseTemplate::new(500),
        ResponseTemplate::new(200).set_body_json(malformed),
    ] {
        let (server, yazio) = signed_in().await;
        let rows = json!([
            latest(1, 50.0, "dinner", "2026-12-17 19:00:00"),
            latest(2, 50.0, "dinner", "2026-12-16 19:00:00"),
        ]);
        mock_get(&server, LATEST, rows).await;
        Mock::given(path(format!("/v15{}", product_route(1))))
            .respond_with(failure)
            .up_to_n_times(1)
            .mount(&server)
            .await;
        mock_get(&server, &product_route(1), hit(1)).await;
        mock_get(&server, &product_route(2), hit(2)).await;

        let recent = yazio.recent_foods(None).await.unwrap();
        assert!(!recent.complete);
        assert_eq!(product_ids(&recent), [2]);
        assert_eq!(data_requests(&server).await.len(), 3);

        let recent = yazio.recent_foods(None).await.unwrap();
        assert!(recent.complete);
        assert_eq!(product_ids(&recent), [1, 2]);
        assert_eq!(data_requests(&server).await.len(), 5);
    }
}

#[tokio::test]
async fn recent_foods_fail_without_a_list_or_authentication() {
    for (status, error) in [
        (401, DiaryError::Authentication),
        (404, DiaryError::RejectedStatus(404)),
        (500, DiaryError::Unavailable),
    ] {
        let (server, yazio) = signed_in().await;
        Mock::given(path(format!("/v15{LATEST}")))
            .respond_with(ResponseTemplate::new(status))
            .mount(&server)
            .await;
        assert_eq!(yazio.recent_foods(None).await, Err(error));
    }

    let (server, yazio) = signed_in().await;
    mock_get(&server, LATEST, json!({"products": []})).await;
    let result = yazio.recent_foods(None).await;
    assert_eq!(result, Err(DiaryError::InvalidResponse));

    let (server, yazio) = signed_in().await;
    let rows = json!([latest(1, 50.0, "dinner", "2026-12-17 19:00:00")]);
    mock_get(&server, LATEST, rows).await;
    Mock::given(path(format!("/v15{}", product_route(1))))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let result = yazio.recent_foods(None).await;
    assert_eq!(result, Err(DiaryError::Authentication));
}

// --- Saved foods ---

const MEALS: &str = "/user/meals";
const RECIPES: &str = "/user/recipes";
const FAVORITE_PRODUCTS: &str = "/user/favorites/product";
const FAVORITE_RECIPES: &str = "/user/favorites/recipe";

fn saved_meal(name: &str, products: Value, recipes: Value, quick: Value) -> Value {
    let mut meal = items(products, recipes, quick);
    meal["id"] = json!(ENTRY);
    meal["name"] = json!(name);
    meal
}

fn saved_product(n: u128, amount: f64) -> Value {
    json!({"product_id": Uuid::from_u128(n), "amount": amount, "serving": null})
}

fn saved_recipe(n: u128, portions: f64) -> Value {
    json!({"recipe_id": Uuid::from_u128(n), "portion_count": portions})
}

/// Favorites have an ID of their own, which must never be used to load anything.
fn favorite(mut row: Value) -> Value {
    row["id"] = json!(ENTRY);
    row
}

/// Answers every detail request with the same product or recipe.
async fn mock_details(server: &MockServer) {
    for (route, body) in [("products", hit(1)), ("recipes", recipe())] {
        Mock::given(method("GET"))
            .and(path_regex(format!("^/v15/{route}/[0-9a-f-]+$")))
            .respond_with(ResponseTemplate::new(200).set_body_json(body))
            .mount(server)
            .await;
    }
}

/// Reads saved foods from these lists and returns the paths of all detail requests.
async fn read_saved(
    kind: SavedKind,
    name: Option<&str>,
    lists: &[(&str, &Value)],
) -> (Result<SavedFoods, DiaryError>, Vec<String>) {
    let (server, yazio) = signed_in().await;
    for (route, body) in lists {
        mock_get(&server, route, (*body).clone()).await;
    }
    mock_details(&server).await;
    let result = yazio.saved_foods(kind, name).await;
    let mut requests = data_requests(&server).await;
    requests.retain(|path| !path.starts_with("/v15/user/"));
    (result, requests)
}

fn chili_portions(portions: f64) -> Intake {
    Intake {
        recipe_id: Some(RECIPE),
        name: Some("Chili".into()),
        portions: Some(portions),
        nutrients: Nutrients {
            kcal: Some(400.0 * portions),
            protein_g: Some(30.0 * portions),
            carbs_g: Some(40.0 * portions),
            fat_g: Some(10.0 * portions),
        },
        ..Intake::new(IntakeKind::Recipe)
    }
}

fn skyr_grams(amount: f64) -> Intake {
    Intake {
        product_id: Some(PRODUCT),
        name: Some("Skyr".into()),
        brand: Some("Dairy".into()),
        unit: Some(Unit::G),
        amount: Some(amount),
        nutrients: Nutrients {
            kcal: Some(0.5 * amount),
            protein_g: Some(0.25 * amount),
            carbs_g: Some(0.125 * amount),
            fat_g: Some(0.0),
        },
        ..Intake::new(IntakeKind::Product)
    }
}

#[tokio::test]
async fn saved_meals_describe_every_item_and_load_each_record_once() {
    let quick = json!([{"name": "Cake", "nutrients": {"energy.energy": 250.0}}]);
    let body = json!([
        saved_meal(
            "Lunch",
            json!([saved_product(0x10, 200.0), saved_product(0x10, 100.0)]),
            json!([saved_recipe(0x30, 1.5)]),
            quick,
        ),
        saved_meal(
            "Dinner",
            json!([saved_product(0x10, 50.0)]),
            json!([saved_recipe(0x30, 0.5)]),
            json!([]),
        ),
    ]);
    let (saved, details) = read_saved(SavedKind::Meals, None, &[(MEALS, &body)]).await;
    let cake = Intake {
        name: Some("Cake".into()),
        nutrients: Nutrients {
            kcal: Some(250.0),
            ..Default::default()
        },
        ..Intake::new(IntakeKind::Quick)
    };
    let meal = |name: &str, items| SavedMeal {
        name: Some(name.into()),
        items,
    };
    let expected = vec![
        meal(
            "Lunch",
            vec![
                skyr_grams(200.0),
                skyr_grams(100.0),
                chili_portions(1.5),
                cake,
            ],
        ),
        meal("Dinner", vec![skyr_grams(50.0), chili_portions(0.5)]),
    ];
    assert_eq!(saved, Ok(SavedFoods::meals(true, expected)));
    assert_eq!(
        details,
        [
            format!("/v15/products/{PRODUCT}"),
            format!("/v15/recipes/{RECIPE}")
        ]
    );
}

#[tokio::test]
async fn saved_meals_are_filtered_by_name_before_details_are_loaded() {
    let one =
        |name: &str, n| saved_meal(name, json!([saved_product(n, 1.0)]), json!([]), json!([]));
    let body = json!([one("Quick Lunch", 1), one("Dinner", 2), one("LUNCH Box", 3)]);
    for (filter, names, loaded) in [
        ("lunch", vec!["Quick Lunch", "LUNCH Box"], vec![1, 3]),
        (" box  lunch ", vec!["LUNCH Box"], vec![3]),
        ("pizza", vec![], vec![]),
    ] {
        let lists = [(MEALS, &body)];
        let (saved, details) = read_saved(SavedKind::Meals, Some(filter), &lists).await;
        let saved = saved.unwrap();
        assert!(saved.complete);
        let meals = saved.meals.unwrap();
        let found: Vec<_> = meals.iter().filter_map(|m| m.name.as_deref()).collect();
        assert_eq!(found, names, "{filter}");
        let expected: Vec<_> = loaded
            .into_iter()
            .map(|n| format!("/v15{}", product_route(n)))
            .collect();
        assert_eq!(details, expected, "{filter}");
    }
}

#[tokio::test]
async fn saved_foods_return_at_most_15_entries_and_say_so() {
    for (total, complete) in [(15, true), (16, false)] {
        let meals: Vec<_> = (1..=total)
            .map(|n| {
                saved_meal(
                    "Lunch",
                    json!([saved_product(n, 1.0)]),
                    json!([]),
                    json!([]),
                )
            })
            .collect();
        let recipes: Vec<_> = (1..=total).map(Uuid::from_u128).collect();
        // One recipe among many products still gets a place.
        let products: Vec<_> = (2..=total)
            .map(|n| favorite(saved_product(n, 1.0)))
            .collect();
        let favorite_recipes = json!([favorite(saved_recipe(0x30, 1.5))]);
        let (meals, recipes, products) = (json!(meals), json!(recipes), json!(products));
        let lists = [
            (MEALS, &meals),
            (RECIPES, &recipes),
            (FAVORITE_PRODUCTS, &products),
            (FAVORITE_RECIPES, &favorite_recipes),
        ];
        for kind in [SavedKind::Meals, SavedKind::Recipes, SavedKind::Favorites] {
            for name in [None, Some("l")] {
                // Everything but the product name contains an l.
                if name.is_some() && kind == SavedKind::Favorites {
                    continue;
                }
                let (saved, details) = read_saved(kind, name, &lists).await;
                let saved = saved.unwrap();
                assert_eq!(saved.complete, complete, "{kind:?} {total}");
                assert_eq!(count(&saved), MAX_SAVED, "{kind:?} {total}");
                assert_eq!(details.len(), MAX_SAVED, "{kind:?} {total}");
                if let Some(favorites) = saved.favorites {
                    assert!(favorites.contains(&chili_portions(1.5)));
                }
            }
        }
    }
}

fn count(saved: &SavedFoods) -> usize {
    let lens = [
        saved.meals.as_ref().map(Vec::len),
        saved.recipes.as_ref().map(Vec::len),
        saved.favorites.as_ref().map(Vec::len),
    ];
    // Only the requested list is present.
    assert_eq!(lens.iter().flatten().count(), 1);
    lens.into_iter().flatten().sum()
}

#[tokio::test]
async fn saved_meals_share_40_detail_requests_across_kinds_and_meals() {
    // Each meal has seven products and one recipe of its own, then a repeated product.
    let meal = |n: u128| {
        let mut products: Vec<_> = (0..7).map(|i| saved_product(n * 100 + i, 1.0)).collect();
        products.push(saved_product(100, 1.0));
        saved_meal(
            "Lunch",
            json!(products),
            json!([saved_recipe(n * 100, 1.0)]),
            json!([]),
        )
    };
    for (total, complete) in [(5, true), (6, false)] {
        let body = json!((1..=total).map(meal).collect::<Vec<_>>());
        let (saved, details) = read_saved(SavedKind::Meals, None, &[(MEALS, &body)]).await;
        let saved = saved.unwrap();
        assert_eq!(saved.complete, complete);
        assert_eq!(details.len(), 40);
        let unique: HashSet<_> = details.iter().collect();
        assert_eq!(unique.len(), 40);
        let meals = saved.meals.unwrap();
        assert_eq!(meals.len(), total as usize);
        if !complete {
            // The rows keep their ID and amount, and known details are still used.
            let items = &meals[5].items;
            assert_eq!(items.len(), 9);
            let unread = Intake {
                product_id: Some(Uuid::from_u128(600)),
                amount: Some(1.0),
                ..Intake::new(IntakeKind::Product)
            };
            assert_eq!(items[0], unread);
            assert_eq!(items[7].name.as_deref(), Some("Skyr"));
        }
    }
}

#[tokio::test]
async fn name_filters_on_recipes_and_favorites_stop_after_40_details() {
    for (total, complete) in [(40, true), (41, false)] {
        let ids = json!((1..=total).map(Uuid::from_u128).collect::<Vec<_>>());
        let products: Vec<_> = (2..=total)
            .map(|n| favorite(saved_product(n, 1.0)))
            .collect();
        let products = json!(products);
        let recipes = json!([favorite(saved_recipe(0x30, 1.5))]);
        let lists = [
            (RECIPES, &ids),
            (FAVORITE_PRODUCTS, &products),
            (FAVORITE_RECIPES, &recipes),
        ];
        for (kind, name, found) in [
            (SavedKind::Recipes, "pizza", 0),
            (SavedKind::Favorites, "chili", 1),
        ] {
            let (saved, details) = read_saved(kind, Some(name), &lists).await;
            let saved = saved.unwrap();
            assert_eq!(saved.complete, complete, "{kind:?} {total}");
            assert_eq!(count(&saved), found);
            assert_eq!(details.len(), 40);
        }
    }
}

#[tokio::test]
async fn saved_recipes_are_listed_once_with_nutrients_per_portion() {
    let body = json!([RECIPE, RECIPE]);
    let (saved, details) = read_saved(SavedKind::Recipes, None, &[(RECIPES, &body)]).await;
    let chili = SavedRecipe {
        recipe_id: RECIPE,
        name: Some("Chili".into()),
        per_portion: chili_portions(1.0).nutrients,
    };
    assert_eq!(saved, Ok(SavedFoods::recipes(true, vec![chili])));
    assert_eq!(details, [format!("/v15/recipes/{RECIPE}")]);
}

#[tokio::test]
async fn favorites_of_both_kinds_keep_their_amounts() {
    let products = json!([
        favorite(saved_product(0x10, 150.0)),
        favorite(saved_product(0x10, 30.0))
    ]);
    let recipes = json!([favorite(saved_recipe(0x30, 1.5))]);
    let lists = [(FAVORITE_PRODUCTS, &products), (FAVORITE_RECIPES, &recipes)];
    let (saved, details) = read_saved(SavedKind::Favorites, None, &lists).await;
    let expected = vec![skyr_grams(150.0), chili_portions(1.5), skyr_grams(30.0)];
    assert_eq!(saved, Ok(SavedFoods::favorites(true, expected)));
    assert_eq!(details.len(), 2);
}

#[tokio::test]
async fn empty_saved_lists_are_complete() {
    let empty = json!([]);
    let lists = [
        (MEALS, &empty),
        (RECIPES, &empty),
        (FAVORITE_PRODUCTS, &empty),
        (FAVORITE_RECIPES, &empty),
    ];
    for (kind, expected) in [
        (SavedKind::Meals, SavedFoods::meals(true, vec![])),
        (SavedKind::Recipes, SavedFoods::recipes(true, vec![])),
        (SavedKind::Favorites, SavedFoods::favorites(true, vec![])),
    ] {
        for name in [None, Some("lunch")] {
            let (saved, details) = read_saved(kind, name, &lists).await;
            assert_eq!(saved, Ok(expected.clone()));
            assert!(details.is_empty());
        }
    }
}

#[tokio::test]
async fn unreadable_saved_rows_are_incomplete_but_malformed_lists_are_errors() {
    let good = saved_meal("Lunch", json!([]), json!([]), json!([]));
    let bad_products = json!([{"product_id": "?", "amount": 1}, saved_product(0x10, 1.0)]);
    let bad_product = json!([{"product_id": "?", "amount": 1}]);
    let empty = json!([]);
    for (kind, lists, listed) in [
        (SavedKind::Meals, vec![(MEALS, json!(["?", good]))], Some(1)),
        (SavedKind::Meals, vec![(MEALS, json!(["?", {}]))], Some(0)),
        (SavedKind::Meals, vec![(MEALS, json!({}))], None),
        (
            SavedKind::Recipes,
            vec![(RECIPES, json!([7, RECIPE]))],
            Some(1),
        ),
        (
            SavedKind::Recipes,
            vec![(RECIPES, json!([7, "?"]))],
            Some(0),
        ),
        (SavedKind::Recipes, vec![(RECIPES, json!({}))], None),
        (
            SavedKind::Favorites,
            vec![
                (FAVORITE_PRODUCTS, bad_products),
                (FAVORITE_RECIPES, empty.clone()),
            ],
            Some(1),
        ),
        // One readable list is still useful.
        (
            SavedKind::Favorites,
            vec![
                (FAVORITE_PRODUCTS, bad_product.clone()),
                (FAVORITE_RECIPES, json!([saved_recipe(0x30, 1.0)])),
            ],
            Some(1),
        ),
        (
            SavedKind::Favorites,
            vec![
                (FAVORITE_PRODUCTS, bad_product.clone()),
                (FAVORITE_RECIPES, json!([{"recipe_id": 7}])),
            ],
            Some(0),
        ),
        (
            SavedKind::Favorites,
            vec![
                (FAVORITE_PRODUCTS, bad_product),
                (FAVORITE_RECIPES, json!({})),
            ],
            Some(0),
        ),
        (
            SavedKind::Favorites,
            vec![
                (FAVORITE_PRODUCTS, json!({})),
                (FAVORITE_RECIPES, json!({})),
            ],
            None,
        ),
    ] {
        let borrowed: Vec<_> = lists.iter().map(|(route, body)| (*route, body)).collect();
        let (saved, _) = read_saved(kind, None, &borrowed).await;
        match listed {
            Some(listed) => {
                let saved = saved.unwrap();
                assert!(!saved.complete, "{lists:?}");
                assert_eq!(count(&saved), listed, "{lists:?}");
            }
            None => assert_eq!(saved, Err(DiaryError::InvalidResponse), "{lists:?}"),
        }
    }
}

#[tokio::test]
async fn unreadable_parts_of_a_saved_meal_keep_the_rest() {
    let meal = || {
        saved_meal(
            "Lunch",
            json!([saved_product(0x10, 100.0)]),
            json!([]),
            json!([]),
        )
    };
    for (field, value, items) in [
        ("name", Value::Null, 1),
        ("products", Value::Null, 0),
        ("recipe_portions", json!("none"), 1),
        ("simple_products", json!([{"name": "Cake"}]), 2),
        ("products", json!([{"product_id": PRODUCT}]), 1),
    ] {
        let mut body = meal();
        body[field] = value;
        let body = json!([body]);
        let (saved, _) = read_saved(SavedKind::Meals, None, &[(MEALS, &body)]).await;
        let saved = saved.unwrap();
        assert!(!saved.complete, "{field}");
        let meals = saved.meals.unwrap();
        assert_eq!(meals[0].items.len(), items, "{field}");
        assert_eq!(meals[0].name.is_some(), field != "name");

        // Without a name, nobody knows whether the filter would match.
        let (saved, _) = read_saved(SavedKind::Meals, Some("lunch"), &[(MEALS, &body)]).await;
        let saved = saved.unwrap();
        assert!(!saved.complete);
        assert_eq!(count(&saved), usize::from(field != "name"));
    }
}

#[tokio::test]
async fn failed_saved_details_are_reported_and_not_requested_again() {
    let products = json!([saved_product(0x10, 1.0), saved_product(0x10, 2.0)]);
    let recipes = json!([saved_recipe(0x30, 1.0), saved_recipe(0x30, 2.0)]);
    let meals = json!([saved_meal(
        "Lunch",
        products.clone(),
        recipes.clone(),
        json!([])
    )]);
    let ids = json!([RECIPE]);
    for status in [403, 404, 429, 500] {
        for (kind, name, rows, requests) in [
            (SavedKind::Meals, None, 1, 2),
            (SavedKind::Recipes, None, 1, 1),
            (SavedKind::Recipes, Some("chili"), 0, 1),
            (SavedKind::Favorites, None, 4, 2),
            (SavedKind::Favorites, Some("chili"), 0, 2),
        ] {
            let (server, yazio) = signed_in().await;
            for (route, body) in [
                (MEALS, &meals),
                (RECIPES, &ids),
                (FAVORITE_PRODUCTS, &products),
                (FAVORITE_RECIPES, &recipes),
            ] {
                mock_get(&server, route, body.clone()).await;
            }
            Mock::given(path_regex("^/v15/(products|recipes)/"))
                .respond_with(ResponseTemplate::new(status))
                .expect(requests)
                .mount(&server)
                .await;
            let saved = yazio.saved_foods(kind, name).await.unwrap();
            assert!(!saved.complete);
            assert_eq!(count(&saved), rows, "{kind:?} {status}");
            if let Some(meals) = saved.meals {
                let ids: Vec<_> = meals[0].items.iter().map(|i| i.recipe_id).collect();
                assert_eq!(ids, [None, None, Some(RECIPE), Some(RECIPE)]);
                assert_eq!(meals[0].items[1].product_id, Some(PRODUCT));
                assert_eq!(meals[0].items[1].amount, Some(2.0));
            }
        }
    }
}

#[tokio::test]
async fn unavailable_saved_lists_fail_unless_other_favorites_remain() {
    let empty = json!([]);
    for (kind, broken, expected) in [
        (SavedKind::Meals, MEALS, Err(DiaryError::Unavailable)),
        (SavedKind::Recipes, RECIPES, Err(DiaryError::Unavailable)),
        (
            SavedKind::Favorites,
            FAVORITE_PRODUCTS,
            Ok(SavedFoods::favorites(false, vec![])),
        ),
        (
            SavedKind::Favorites,
            FAVORITE_RECIPES,
            Ok(SavedFoods::favorites(false, vec![])),
        ),
    ] {
        let (server, yazio) = signed_in().await;
        Mock::given(path(format!("/v15{broken}")))
            .respond_with(ResponseTemplate::new(500))
            .mount(&server)
            .await;
        for route in [FAVORITE_PRODUCTS, FAVORITE_RECIPES] {
            mock_get(&server, route, empty.clone()).await;
        }
        assert_eq!(yazio.saved_foods(kind, None).await, expected, "{broken}");
    }
    let (_server, yazio) = signed_in().await;
    assert_eq!(
        yazio.saved_foods(SavedKind::Favorites, None).await,
        Err(DiaryError::RejectedStatus(404))
    );
}

#[tokio::test]
async fn authentication_errors_abort_saved_foods() {
    let products = json!([saved_product(1, 1.0), saved_product(2, 1.0)]);
    let recipes = json!([saved_recipe(0x30, 1.0)]);
    let meals = json!([saved_meal(
        "Lunch",
        products.clone(),
        recipes.clone(),
        json!([])
    )]);
    let ids = json!([RECIPE, PRODUCT]);
    let lists = [
        (MEALS, &meals),
        (RECIPES, &ids),
        (FAVORITE_PRODUCTS, &products),
        (FAVORITE_RECIPES, &recipes),
    ];
    // The renewal after a 401 repeats a list, but never a detail. Then nothing else is requested.
    for (kind, refused, requests) in [
        (SavedKind::Meals, MEALS, 2),
        (SavedKind::Meals, "/products/", 2),
        (SavedKind::Recipes, RECIPES, 2),
        (SavedKind::Recipes, "/recipes/", 2),
        (SavedKind::Favorites, FAVORITE_PRODUCTS, 2),
        (SavedKind::Favorites, FAVORITE_RECIPES, 3),
        (SavedKind::Favorites, "/products/", 3),
    ] {
        let (server, yazio) = signed_in().await;
        Mock::given(path_regex(format!("^/v15{refused}")))
            .respond_with(ResponseTemplate::new(401))
            .mount(&server)
            .await;
        for (route, body) in lists {
            mock_get(&server, route, body.clone()).await;
        }
        mock_details(&server).await;
        assert_eq!(
            yazio.saved_foods(kind, None).await,
            Err(DiaryError::Authentication),
            "{refused}"
        );
        assert_eq!(data_requests(&server).await.len(), requests, "{refused}");
    }
}

/// The token is revoked while details are loading, and a renewed one would work.
#[tokio::test]
async fn a_refused_saved_detail_is_never_repeated_within_the_call() {
    let products: Vec<_> = (1..=41).map(|n| saved_product(n, 1.0)).collect();
    let products = json!(products);
    let meals = json!([saved_meal("Lunch", products.clone(), json!([]), json!([]))]);
    let ids = json!((1..=41).map(Uuid::from_u128).collect::<Vec<_>>());
    for (kind, name, collection) in [
        (SavedKind::Meals, None, "products"),
        (SavedKind::Recipes, Some("pizza"), "recipes"),
        (SavedKind::Favorites, Some("pizza"), "products"),
    ] {
        for position in [1, 17, 40] {
            let server = MockServer::start().await;
            mock_grant(
                &server,
                json!({"grant_type": "password"}),
                token(1, 3600),
                1,
            )
            .await;
            mock_grant(
                &server,
                json!({"grant_type": "refresh_token", "refresh_token": "refresh-1"}),
                token(2, 3600),
                1,
            )
            .await;
            let refused = format!("/v15/{collection}/{}", Uuid::from_u128(position));
            Mock::given(path(refused.clone()))
                .and(header("authorization", "Bearer access-1"))
                .respond_with(ResponseTemplate::new(401))
                .expect(1)
                .mount(&server)
                .await;
            for (route, body) in [
                (MEALS, &meals),
                (RECIPES, &ids),
                (FAVORITE_PRODUCTS, &products),
                (FAVORITE_RECIPES, &json!([])),
            ] {
                mock_get(&server, route, body.clone()).await;
            }
            mock_details(&server).await;

            let yazio = client(&server);
            assert_eq!(
                yazio.saved_foods(kind, name).await,
                Err(DiaryError::Authentication)
            );
            let details = async || {
                let mut requests = data_requests(&server).await;
                requests.retain(|path| !path.starts_with("/v15/user/"));
                requests
            };
            let sent = details().await;
            assert_eq!(sent.len(), position as usize, "{kind:?}");
            assert_eq!(sent.last(), Some(&refused));
            let unique: HashSet<_> = sent.iter().collect();
            assert_eq!(unique.len(), sent.len());

            // The refused token was dropped, so the next call renews it and works.
            let saved = yazio.saved_foods(kind, name).await.unwrap();
            assert!(!saved.complete);
            assert_eq!(details().await.len(), sent.len() + 40);
        }
    }
}

// --- Writes ---

#[tokio::test]
async fn add_sends_one_batch() {
    let (server, yazio) = signed_in().await;
    let item = |id: u128| {
        json!({
            "id": Uuid::from_u128(id), "product_id": PRODUCT, "date": "2026-12-17 00:00:00",
            "daytime": "lunch", "amount": 150.0, "serving": null, "serving_quantity": null,
        })
    };
    Mock::given(method("POST"))
        .and(path("/v15/user/consumed-items"))
        .and(body_json(json!({
            "products": [item(1), item(2)], "recipe_portions": [], "simple_products": [],
        })))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    yazio.add(&[entry(1), entry(2)]).await.unwrap();
}

#[tokio::test]
async fn a_mixed_meal_is_one_batch_that_reads_back_unchanged() {
    let (server, yazio) = signed_in().await;
    let mut meal = [entry(1), entry(2), entry(3)];
    meal[1].item = recipe_item(0.01);
    meal[2].item = recipe_item(100.0);
    let portions = |id: u128, count: f64| {
        json!({
            "id": Uuid::from_u128(id), "recipe_id": RECIPE, "date": "2026-12-17 00:00:00",
            "daytime": "lunch", "portion_count": count,
        })
    };
    let body = json!({
        "products": [{
            "id": Uuid::from_u128(1), "product_id": PRODUCT, "date": "2026-12-17 00:00:00",
            "daytime": "lunch", "amount": 150.0, "serving": null, "serving_quantity": null,
        }],
        "recipe_portions": [portions(2, 0.01), portions(3, 100.0)],
        "simple_products": [],
    });
    Mock::given(method("POST"))
        .and(path("/v15/user/consumed-items"))
        .and(body_json(&body))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    mock_get(&server, "/user/consumed-items", body).await;
    yazio.add(&meal).await.unwrap();
    assert_eq!(yazio.entries(date()).await.unwrap().rows, meal);
}

#[tokio::test]
async fn quick_entries_are_sent_with_given_values_only_and_read_back() {
    let (server, yazio) = signed_in().await;
    let mut meal = [entry(1), entry(2), entry(3), entry(4)];
    meal[1].item = recipe_item(0.5);
    meal[2].item = quick_item("Döner (groß)", 650.25, [Some(0.0), None, Some(31.5)]);
    meal[3].item = quick_item("Dressing", 0.0, [None; 3]);
    let quick = |id: u128, name: &str, nutrients: Value| {
        json!({
            "id": Uuid::from_u128(id), "date": "2026-12-17 00:00:00", "daytime": "lunch",
            "name": name, "nutrients": nutrients,
        })
    };
    let body = json!({
        "products": [{
            "id": Uuid::from_u128(1), "product_id": PRODUCT, "date": "2026-12-17 00:00:00",
            "daytime": "lunch", "amount": 150.0, "serving": null, "serving_quantity": null,
        }],
        "recipe_portions": [{
            "id": Uuid::from_u128(2), "recipe_id": RECIPE, "date": "2026-12-17 00:00:00",
            "daytime": "lunch", "portion_count": 0.5,
        }],
        "simple_products": [
            quick(3, "Döner (groß)", json!({
                "energy.energy": 650.25, "nutrient.protein": 0.0, "nutrient.fat": 31.5,
            })),
            quick(4, "Dressing", json!({"energy.energy": 0.0})),
        ],
    });
    Mock::given(method("POST"))
        .and(path("/v15/user/consumed-items"))
        .and(body_json(&body))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    mock_get(&server, "/user/consumed-items", body).await;
    yazio.add(&meal).await.unwrap();
    let entries = yazio.entries(date()).await.unwrap();
    assert_eq!(entries.rows, meal);
    assert!(entries.other_ids.is_empty() && entries.retimed_ids.is_empty() && entries.complete);
}

/// Unusable macros count as absent, so they only matter if they were sent.
#[tokio::test]
async fn quick_rows_keep_what_is_readable_and_mark_another_time() {
    let kcal = 250.0;
    for (nutrients, macros) in [
        (nutrients(kcal, 1.0, 2.0, 3.0), [1.0, 2.0, 3.0].map(Some)),
        (json!({"energy.energy": 250}), [None; 3]),
        (
            json!({
                "energy.energy": kcal, "nutrient.protein": null, "nutrient.carb": "2",
                "nutrient.fat": 3, "nutrient.sugar": 1,
            }),
            [None, None, Some(3.0)],
        ),
    ] {
        for (time, retimed) in [("00:00:00", vec![]), ("12:30:00", vec![ENTRY])] {
            let mut row = eaten(json!({"name": " Cake", "nutrients": nutrients}));
            row["date"] = json!(format!("2026-12-17 {time}"));
            let (server, yazio) = signed_in().await;
            let body = items(json!([]), json!([]), json!([row]));
            mock_get(&server, "/user/consumed-items", body).await;
            let entries = yazio.entries(date()).await.unwrap();
            let expected = Entry {
                id: ENTRY,
                // Any difference to the sent name has to stay visible.
                item: quick_item(" Cake", kcal, macros),
                meal: Meal::Breakfast,
                date: date(),
            };
            assert_eq!(entries.rows, [expected]);
            assert_eq!(entries.retimed_ids, retimed);
            assert!(entries.other_ids.is_empty() && entries.complete);
        }
    }
}

/// Values by position are an unknown format, even if they would match what was sent.
#[tokio::test]
async fn quick_rows_with_nutrients_in_an_array_are_unreadable() {
    let own = Entry {
        item: quick_item("Cake", 250.0, [None; 3]),
        meal: Meal::Breakfast,
        ..entry(ENTRY.as_u128())
    };
    let foreign = Uuid::from_u128(1);
    let row = |id: Uuid, nutrients: Value| {
        let mut row = eaten(json!({"name": "Cake", "nutrients": nutrients}));
        row["id"] = json!(id);
        row["date"] = json!("2026-12-17 00:00:00");
        row
    };
    for array in [
        json!([250, null, null, null]),
        json!([250.0, 1.0, 2.0, 3.0]),
        json!([250]),
        json!([{"energy.energy": 250.0}]),
        json!([]),
    ] {
        let (server, yazio) = signed_in().await;
        let body = items(json!([]), json!([]), json!([row(ENTRY, array.clone())]));
        mock_get(&server, "/user/consumed-items", body).await;
        let entries = yazio.entries(date()).await.unwrap();
        assert_eq!(entries.rows, [], "{array}");
        assert_eq!(entries.other_ids, [ENTRY], "{array}");
        assert_eq!(entries.verify([&own]), Err(DiaryError::InvalidResponse));

        // The same row of someone else hides nothing.
        let (server, yazio) = signed_in().await;
        let readable = row(ENTRY, json!({"energy.energy": 250.0}));
        let rows = json!([row(foreign, array.clone()), readable]);
        let body = items(json!([]), json!([]), rows);
        mock_get(&server, "/user/consumed-items", body).await;
        let entries = yazio.entries(date()).await.unwrap();
        assert_eq!(entries.rows, std::slice::from_ref(&own), "{array}");
        assert_eq!(entries.other_ids, [foreign], "{array}");
        assert_eq!(entries.verify([&own]), Ok(()));
    }
}

/// A 2xx reply proves nothing. Reading shows which part of a meal arrived.
#[tokio::test]
async fn a_partly_stored_meal_reads_back_without_the_missing_quick_entry() {
    let (server, yazio) = signed_in().await;
    let mut meal = [entry(1), entry(2)];
    meal[1].item = quick_item("Cake", 250.0, [None; 3]);
    Mock::given(method("POST"))
        .and(path("/v15/user/consumed-items"))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    let mut product = eaten_product(150.0);
    product["id"] = json!(meal[0].id);
    product["daytime"] = json!("lunch");
    let body = items(json!([product]), json!([]), json!([]));
    mock_get(&server, "/user/consumed-items", body).await;
    yazio.add(&meal).await.unwrap();
    let entries = yazio.entries(date()).await.unwrap();
    assert_eq!(entries.rows, meal[..1]);
    assert_eq!(entries.verify(&meal), Ok(()));
}

#[tokio::test]
async fn remove_sends_one_batch() {
    let (server, yazio) = signed_in().await;
    let ids = [Uuid::from_u128(1), Uuid::from_u128(2)];
    Mock::given(method("DELETE"))
        .and(path("/v15/user/consumed-items"))
        .and(body_json(ids))
        .respond_with(ResponseTemplate::new(204))
        .expect(1)
        .mount(&server)
        .await;
    yazio.remove(&ids).await.unwrap();
}

#[tokio::test]
async fn invalid_input_never_reaches_the_network() {
    let server = MockServer::start().await;
    let yazio = client(&server);

    for amount in [0.0, -1.0, f64::NAN, f64::INFINITY, 1e9] {
        for item in [product_item(amount), recipe_item(amount)] {
            let entries = [Entry { item, ..entry(1) }];
            assert_eq!(
                yazio.add(&entries).await,
                Err(DiaryError::Rejected),
                "{amount}"
            );
        }
    }
    // One item that cannot be sent holds back the whole meal.
    for item in [
        recipe_item(100.01),
        Item::Recipe {
            recipe_id: Uuid::nil(),
            portions: 1.0,
        },
        quick_item("", 250.0, [None; 3]),
        quick_item(" ", 250.0, [None; 3]),
        quick_item("Cake\n", 250.0, [None; 3]),
        quick_item("\u{202e}Cake", 250.0, [None; 3]),
        quick_item(&"a".repeat(81), 250.0, [None; 3]),
        quick_item("Cake", -1.0, [None; 3]),
        quick_item("Cake", 10000.01, [None; 3]),
        quick_item("Cake", f64::NAN, [None; 3]),
        quick_item("Cake", 250.0, [Some(-1.0), None, None]),
        quick_item("Cake", 250.0, [None, Some(1000.01), None]),
        quick_item("Cake", 250.0, [None, None, Some(f64::NAN)]),
    ] {
        let entries = [entry(1), Entry { item, ..entry(2) }];
        assert_eq!(yazio.add(&entries).await, Err(DiaryError::Rejected));
    }
    assert_eq!(yazio.recipe(Uuid::nil()).await, Err(DiaryError::Rejected));
    let too_many: Vec<_> = (1..=MAX_BATCH as u128 + 1).map(entry).collect();
    let ids: Vec<_> = too_many.iter().map(|entry| entry.id).collect();
    let no_product = Entry {
        item: Item::Product {
            product_id: Uuid::nil(),
            amount: 150.0,
        },
        ..entry(1)
    };
    for entries in [
        &too_many[..],
        &[entry(1), entry(1)],
        &[entry(0)],
        &[no_product],
    ] {
        assert_eq!(yazio.add(entries).await, Err(DiaryError::Rejected));
    }
    for ids in [&ids[..], &[ENTRY, ENTRY], &[Uuid::nil()]] {
        assert_eq!(yazio.remove(ids).await, Err(DiaryError::Rejected));
    }
    for query in ["", "  ", "a\nb", &"x".repeat(201)] {
        assert_eq!(yazio.search(query).await, Err(DiaryError::Rejected));
    }
    assert_eq!(yazio.product(Uuid::nil()).await, Err(DiaryError::Rejected));
    assert_eq!(yazio.day(Date::MIN).await, Err(DiaryError::Rejected));
    assert_eq!(yazio.exercises(Date::MIN).await, Err(DiaryError::Rejected));

    // Empty batches are a no-op.
    yazio.add(&[]).await.unwrap();
    yazio.remove(&[]).await.unwrap();

    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn failed_writes_are_sent_exactly_once() {
    for (status, error) in [
        (400, DiaryError::RejectedStatus(400)),
        (401, DiaryError::Authentication),
        (403, DiaryError::RejectedStatus(403)),
        (404, DiaryError::RejectedStatus(404)),
        (429, DiaryError::Unavailable),
        (500, DiaryError::Unavailable),
        (503, DiaryError::Unavailable),
    ] {
        let (server, yazio) = signed_in().await;
        mock_status(&server, "POST", status, 1).await;
        mock_status(&server, "DELETE", status, 1).await;
        let mut meal = [entry(1), entry(2)];
        meal[1].item = quick_item("Cake", 250.0, [None; 3]);
        assert_eq!(yazio.add(&meal).await, Err(error), "add {status}");
        assert_eq!(yazio.remove(&[ENTRY]).await, Err(error), "remove {status}");
    }
}

#[tokio::test]
async fn unauthorized_write_renews_the_token_for_the_next_call() {
    let server = MockServer::start().await;
    mock_grant(
        &server,
        json!({"grant_type": "password"}),
        token(1, 3600),
        1,
    )
    .await;
    mock_grant(
        &server,
        json!({"grant_type": "refresh_token"}),
        token(2, 3600),
        1,
    )
    .await;
    for (bearer, status) in [("Bearer access-1", 401), ("Bearer access-2", 204)] {
        Mock::given(method("POST"))
            .and(header("authorization", bearer))
            .and(path("/v15/user/consumed-items"))
            .respond_with(ResponseTemplate::new(status))
            .expect(1)
            .mount(&server)
            .await;
    }
    let yazio = client(&server);
    assert_eq!(
        yazio.add(&[entry(1)]).await,
        Err(DiaryError::Authentication)
    );
    yazio.add(&[entry(1)]).await.unwrap();
}

// --- Weight and training ---

const BODY_VALUES: &str = "/user/bodyvalues";

fn weight(kg: f64) -> Measurement {
    Measurement {
        id: ENTRY,
        at: date().at(7, 5, 9, 0),
        value: Measured::Weight { kg },
    }
}

fn training(name: &str, minutes: f64, kcal: f64) -> Measurement {
    Measurement {
        value: Measured::Training {
            name: name.into(),
            minutes,
            kcal,
        },
        ..weight(80.0)
    }
}

fn weight_row(id: Uuid, value: Value) -> Value {
    json!({"id": id, "date": "2026-12-17 07:05:09", "value": value})
}

fn training_row(id: Uuid) -> Value {
    json!({"id": id, "date": "2026-12-17 07:05:09", "name": "Rowing", "duration": 45.5, "energy": 0.0})
}

/// Reads the measurements of 2026-12-17 and checks that this takes one request.
async fn read_measurements(kind: Kind, body: &Value) -> Result<Measurements, DiaryError> {
    let route = match kind {
        Kind::Weight => BODY_VALUES,
        Kind::Training => EXERCISES,
    };
    let (server, yazio) = signed_in().await;
    Mock::given(method("GET"))
        .and(path(format!("/v15{route}")))
        .and(query_param("date", "2026-12-17"))
        .respond_with(ResponseTemplate::new(200).set_body_json(body))
        .mount(&server)
        .await;
    let result = yazio.measurements(kind, date()).await;
    assert_eq!(data_requests(&server).await, [format!("/v15{route}")]);
    result
}

#[tokio::test]
async fn measurements_are_sent_once_in_the_exact_format_and_read_back() {
    for (measurement, route, removal, sent, listed) in [
        (
            weight(80.125),
            BODY_VALUES,
            BODY_VALUES,
            json!({"weight": [weight_row(ENTRY, json!(80.125))]}),
            json!({"weight": [weight_row(ENTRY, json!(80.125))], "waist": []}),
        ),
        (
            training("Rowing", 45.5, 0.0),
            EXERCISES,
            "/user/exercises/trainings",
            json!({"custom_training": [training_row(ENTRY)]}),
            json!({"training": [], "custom_training": [training_row(ENTRY)], "activity": null}),
        ),
    ] {
        let (server, yazio) = signed_in().await;
        for (verb, route, body) in [("POST", route, sent), ("DELETE", removal, json!([ENTRY]))] {
            Mock::given(method(verb))
                .and(path(format!("/v15{route}")))
                .and(body_json(body))
                .respond_with(ResponseTemplate::new(204))
                .expect(1)
                .mount(&server)
                .await;
        }
        mock_get(&server, route, listed).await;
        yazio.record(&measurement).await.unwrap();
        let kind = measurement.value.kind();
        let read = yazio.measurements(kind, date()).await.unwrap();
        let expected = Measurements {
            rows: vec![measurement],
            ..Measurements::default()
        };
        assert_eq!(read, expected);
        yazio.erase(kind, ENTRY).await.unwrap();
    }
}

#[tokio::test]
async fn weights_may_be_missing_repeated_or_unreadable() {
    let other = Uuid::from_u128(1);
    for body in [json!({}), json!({"weight": []}), json!({"waist": []})] {
        let read = read_measurements(Kind::Weight, &body).await;
        assert_eq!(read, Ok(Measurements::default()), "{body}");
    }
    let body = json!({"weight": [weight_row(ENTRY, json!(80)), weight_row(other, json!(0))]});
    let read = read_measurements(Kind::Weight, &body).await.unwrap();
    let second = Measurement {
        id: other,
        ..weight(0.0)
    };
    assert_eq!(read.rows, [weight(80.0), second]);

    // An unreadable row is never dropped silently.
    let mut undated = weight_row(ENTRY, json!(80));
    undated["date"] = json!("2026-12-17");
    let mut moved = weight_row(ENTRY, json!(80));
    moved["date"] = json!("2026-12-18 07:05:09");
    let mut missing = weight_row(ENTRY, json!(80));
    missing.as_object_mut().unwrap().remove("value");
    for row in [
        weight_row(ENTRY, Value::Null),
        weight_row(ENTRY, json!("80")),
        undated,
        moved,
        missing,
    ] {
        let body = json!({"weight": [row, weight_row(other, json!(80))]});
        let read = read_measurements(Kind::Weight, &body).await.unwrap();
        assert_eq!((read.rows.len(), read.unreadable.len()), (1, 1), "{body}");
        assert_eq!(read.verify(ENTRY), Err(DiaryError::InvalidResponse));
        assert_eq!(read.verify(other), Ok(()));
    }
    // Without an ID, the row could belong to any request.
    let body = json!({"weight": [{"value": 80}, [ENTRY, "2026-12-17 07:05:09", 80]]});
    let read = read_measurements(Kind::Weight, &body).await.unwrap();
    assert_eq!((read.rows.len(), read.unreadable.len()), (0, 2));
    assert!(read.other_ids.is_empty());
    assert_eq!(read.verify(ENTRY), Err(DiaryError::InvalidResponse));

    // An own ID under another type is neither absent nor a weight.
    let body = json!({"weight": [], "waist": [weight_row(ENTRY, json!(80))]});
    let read = read_measurements(Kind::Weight, &body).await.unwrap();
    assert_eq!((read.rows.len(), read.unreadable.len()), (0, 0));
    assert_eq!(read.verify(ENTRY), Err(DiaryError::InvalidResponse));
}

#[tokio::test]
async fn trainings_of_both_types_are_listed_but_only_custom_ones_can_be_own() {
    let other = Uuid::from_u128(1);
    let body = json!({"training": [training_row(ENTRY)], "custom_training": [training_row(other)]});
    let read = read_measurements(Kind::Training, &body).await.unwrap();
    let ids: Vec<_> = read.rows.iter().map(|row| row.id).collect();
    assert_eq!((ids, read.unreadable.len()), (vec![ENTRY, other], 0));
    assert_eq!(read.verify(ENTRY), Err(DiaryError::InvalidResponse));
    assert_eq!(read.verify(other), Ok(()));

    for (field, value) in [
        ("name", Value::Null),
        ("duration", Value::Null),
        ("duration", json!("45")),
        ("energy", Value::Null),
        ("date", json!("07:05:09")),
        ("date", json!("2026-12-17 07:05:60")),
        ("date", json!("2026-12-16 07:05:09")),
    ] {
        for list in ["training", "custom_training"] {
            let mut body = json!({"training": [], "custom_training": []});
            let mut row = training_row(ENTRY);
            row[field] = value.clone();
            body[list] = json!([row, training_row(other)]);
            let read = read_measurements(Kind::Training, &body).await.unwrap();
            assert_eq!((read.rows.len(), read.unreadable.len()), (1, 1), "{body}");
            assert_eq!(read.verify(ENTRY), Err(DiaryError::InvalidResponse));
        }
    }
    // Any difference to the sent name has to stay visible.
    let mut row = training_row(ENTRY);
    row["name"] = json!(" Rowing");
    let body = json!({"training": [], "custom_training": [row]});
    let read = read_measurements(Kind::Training, &body).await.unwrap();
    assert_eq!(read.rows, [training(" Rowing", 45.5, 0.0)]);
}

#[tokio::test]
async fn unreadable_measurement_lists_are_errors() {
    for (kind, body) in [
        (Kind::Weight, json!([])),
        (Kind::Weight, Value::Null),
        (Kind::Weight, json!({"weight": null})),
        (Kind::Weight, json!({"weight": {}})),
        (Kind::Weight, json!({"error": "temporarily unavailable"})),
        (Kind::Training, json!([])),
        (Kind::Training, json!([[], []])),
        (Kind::Training, json!({})),
        // A missing list could hide trainings.
        (Kind::Training, json!({"custom_training": []})),
        (Kind::Training, json!({"training": []})),
        (
            Kind::Training,
            json!({"training": [], "custom_training": null}),
        ),
    ] {
        let read = read_measurements(kind, &body).await;
        assert_eq!(read, Err(DiaryError::InvalidResponse), "{body}");
    }
    for (status, error) in [
        (401, DiaryError::Authentication),
        (404, DiaryError::RejectedStatus(404)),
        (500, DiaryError::Unavailable),
    ] {
        let (server, yazio) = signed_in().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(status))
            .mount(&server)
            .await;
        for kind in [Kind::Weight, Kind::Training] {
            assert_eq!(yazio.measurements(kind, date()).await, Err(error));
        }
    }
}

#[tokio::test]
async fn invalid_measurements_never_reach_the_network() {
    let server = MockServer::start().await;
    let yazio = client(&server);
    let rejected = Err(DiaryError::Rejected);
    let mut unnamed = weight(80.0);
    unnamed.id = Uuid::nil();
    for bad in [
        unnamed,
        weight(19.9),
        weight(f64::NAN),
        training("Row\n", 30.0, 1.0),
        training("Row", 0.0, 1.0),
        training("Row", 30.0, -1.0),
    ] {
        assert_eq!(yazio.record(&bad).await, rejected, "{bad:?}");
    }
    for kind in [Kind::Weight, Kind::Training] {
        assert_eq!(yazio.erase(kind, Uuid::nil()).await, rejected);
        let read = yazio.measurements(kind, Date::MIN).await;
        assert_eq!(read, Err(DiaryError::Rejected));
    }
    assert!(server.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn failed_measurement_writes_are_sent_exactly_once() {
    for (status, error) in [
        (400, DiaryError::RejectedStatus(400)),
        (401, DiaryError::Authentication),
        (404, DiaryError::RejectedStatus(404)),
        (429, DiaryError::Unavailable),
        (500, DiaryError::Unavailable),
    ] {
        for measurement in [weight(80.0), training("Rowing", 30.0, 200.0)] {
            let (server, yazio) = signed_in().await;
            for verb in ["POST", "DELETE"] {
                Mock::given(method(verb))
                    .and(path_regex("^/v15/user/"))
                    .respond_with(ResponseTemplate::new(status))
                    .expect(1)
                    .mount(&server)
                    .await;
            }
            assert_eq!(yazio.record(&measurement).await, Err(error));
            let kind = measurement.value.kind();
            assert_eq!(yazio.erase(kind, ENTRY).await, Err(error));
        }
    }
    let (server, yazio) = signed_in().await;
    Mock::given(method("POST"))
        .and(path(format!("/v15{BODY_VALUES}")))
        .respond_with(ResponseTemplate::new(204).set_delay(Duration::from_secs(30)))
        .expect(1)
        .mount(&server)
        .await;
    let late = yazio.record(&weight(80.0)).await;
    assert_eq!(late, Err(DiaryError::Unavailable));
}

// --- Transport ---

#[tokio::test]
async fn redirects_are_not_followed() {
    let target = MockServer::start().await;
    let (server, yazio) = signed_in().await;
    Mock::given(path("/v15/user/consumed-items"))
        .respond_with(ResponseTemplate::new(307).insert_header("location", target.uri()))
        .mount(&server)
        .await;
    assert_eq!(
        yazio.entries(date()).await,
        Err(DiaryError::InvalidResponse)
    );
    assert_eq!(
        yazio.add(&[entry(1)]).await,
        Err(DiaryError::InvalidResponse)
    );
    assert!(target.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn oversized_and_non_json_bodies_are_rejected() {
    for body in ["x".repeat(super::http::MAX_BODY_BYTES + 1), "<html>".into()] {
        let (server, yazio) = signed_in().await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .mount(&server)
            .await;
        assert_eq!(
            yazio.entries(date()).await,
            Err(DiaryError::InvalidResponse)
        );
    }
}

#[tokio::test]
async fn timeouts_are_unavailable_and_not_retried() {
    let (server, yazio) = signed_in().await;
    Mock::given(method("POST"))
        .and(path("/v15/user/consumed-items"))
        .respond_with(ResponseTemplate::new(204).set_delay(Duration::from_secs(30)))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(yazio.add(&[entry(1)]).await, Err(DiaryError::Unavailable));
}

#[tokio::test]
async fn water_uses_whole_daily_totals_and_an_unwrapped_post_array_even_for_undo() {
    let (server, yazio) = signed_in().await;
    Mock::given(method("GET"))
        .and(path("/v15/user/water-intake"))
        .and(query_param("date", "2026-12-17"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"water_intake":750.0})))
        .expect(1)
        .mount(&server)
        .await;
    assert_eq!(yazio.water(date()).await, Ok(750));
    for (ml, status) in [(1000, 204), (750, 200), (0, 403)] {
        Mock::given(method("POST"))
            .and(path("/v15/user/water-intake"))
            .and(body_json(
                json!([{"date":"2026-12-17 23:59:59","water_intake":ml}]),
            ))
            .respond_with(ResponseTemplate::new(status))
            .expect(1)
            .mount(&server)
            .await;
        let result = yazio.set_water(date().at(23, 59, 59, 0), ml).await;
        assert_eq!(
            result,
            if status == 403 {
                Err(DiaryError::RejectedStatus(403))
            } else {
                Ok(())
            }
        );
    }
    assert_eq!(
        yazio.set_water(date().at(1, 2, 3, 4), 5).await,
        Err(DiaryError::Rejected)
    );
    assert_eq!(server.received_requests().await.unwrap().len(), 5);
}

#[tokio::test]
async fn water_never_defaults_or_rounds_an_invalid_total() {
    for body in [
        json!({}),
        json!([750]),
        json!({"water_intake":null}),
        json!({"water_intake":"0"}),
        json!({"water_intake":-1}),
        json!({"water_intake":1.5}),
        json!({"water_intake":4294967296u64}),
    ] {
        let (server, yazio) = signed_in().await;
        mock_get(&server, "/user/water-intake", body.clone()).await;
        assert_eq!(
            yazio.water(date()).await,
            Err(DiaryError::InvalidResponse),
            "{body}"
        );
    }
}
