use axum::{Json, Router, extract::Query, http::StatusCode, response::Html, routing::get};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::HashMap;

const API: &str = "https://www.strava.com/api/v3";
// One refresh token per athlete, named by athlete id.
const TOKENS: &str = "tokens";

fn env(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("{key} not set"))
}

// DOMAIN=localhost:<port> is local dev: plain HTTP, and no webhook subscription since Strava
// can't reach us. Strava always accepts localhost as an OAuth callback domain.
fn dev() -> bool {
    env("DOMAIN").starts_with("localhost")
}

fn base_url() -> String {
    let scheme = if dev() { "http" } else { "https" };
    format!("{scheme}://{}", env("DOMAIN"))
}

#[tokio::main]
async fn main() {
    std::fs::create_dir_all(TOKENS).expect("can't create tokens dir");
    let app = Router::new()
        .route("/", get(index))
        .route("/callback", get(callback))
        .route("/webhook", get(verify).post(event));
    let listener = tokio::net::TcpListener::bind("[::]:3000").await.unwrap();
    // Strava hits GET /webhook during registration, so register only once we're listening.
    if !dev() {
        tokio::spawn(register());
    }
    axum::serve(listener, app).await.unwrap();
}

async fn register() {
    let res = reqwest::Client::new()
        .post(format!("{API}/push_subscriptions"))
        .form(&[
            ("client_id", env("STRAVA_CLIENT_ID")),
            ("client_secret", env("STRAVA_CLIENT_SECRET")),
            ("callback_url", format!("{}/webhook", base_url())),
            ("verify_token", env("STRAVA_VERIFY_TOKEN")),
        ])
        .send()
        .await;
    // A 400 "already exists" on restart is expected: Strava allows one subscription per app.
    match res {
        Ok(r) => eprintln!(
            "subscription: {} {}",
            r.status(),
            r.text().await.unwrap_or_default()
        ),
        Err(e) => eprintln!("subscription failed: {e}"),
    }
}

fn page(body: &str) -> Html<String> {
    Html(format!(
        r#"<!doctype html><meta name="viewport" content="width=device-width"><title>Short ride muter</title>
<body style="font:18px system-ui;max-width:32em;margin:4em auto;padding:0 1em">
<h1>Short ride muter</h1>{body}"#
    ))
}

async fn index() -> Html<String> {
    let url = reqwest::Url::parse_with_params(
        "https://www.strava.com/oauth/authorize",
        &[
            ("client_id", env("STRAVA_CLIENT_ID")),
            ("redirect_uri", format!("{}/callback", base_url())),
            ("response_type", "code".into()),
            ("scope", "activity:read_all,activity:write".into()),
        ],
    )
    .unwrap();
    page(&format!(
        r#"<p>Hides your rides under 7&nbsp;km from your followers' feeds.</p>
<p><a href="{url}" style="background:#fc4c02;color:#fff;padding:.6em 1.2em;border-radius:4px;text-decoration:none">Connect with Strava</a>"#
    ))
}

// ponytail: no OAuth `state` check. The token is filed under whichever athlete Strava says
// authorized, so a forged callback can only connect the forger's own account.
async fn callback(Query(q): Query<HashMap<String, String>>) -> Html<String> {
    let retry = r#"<a href="/">Try again</a>"#;
    let (Some(code), Some(scope)) = (q.get("code"), q.get("scope")) else {
        return page(&format!("<p>Strava didn't grant access. {retry}</p>"));
    };
    let granted: Vec<&str> = scope.split(',').collect();
    if !["activity:read_all", "activity:write"]
        .iter()
        .all(|s| granted.contains(s))
    {
        return page(&format!(
            "<p>Leave every permission box checked: reading and editing activities is the whole point. {retry}</p>"
        ));
    }
    let res = oauth([("grant_type", "authorization_code"), ("code", code)]).await;
    match res.map(|t| {
        (
            t["athlete"]["id"].as_u64(),
            t["refresh_token"].as_str().map(String::from),
        )
    }) {
        Ok((Some(id), Some(token))) => {
            std::fs::write(format!("{TOKENS}/{id}"), token).expect("can't save refresh token");
            page("<p>Connected. Rides under 7&nbsp;km will be hidden from now on.</p>")
        }
        other => {
            eprintln!("callback: {:?}", other.err());
            page(&format!("<p>Couldn't connect to Strava. {retry}</p>"))
        }
    }
}

async fn oauth(grant: [(&str, &str); 2]) -> reqwest::Result<Value> {
    let (id, secret) = (env("STRAVA_CLIENT_ID"), env("STRAVA_CLIENT_SECRET"));
    let mut form = vec![
        ("client_id", id.as_str()),
        ("client_secret", secret.as_str()),
    ];
    form.extend(grant);
    reqwest::Client::new()
        .post("https://www.strava.com/oauth/token")
        .form(&form)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await
}

async fn verify(Query(q): Query<HashMap<String, String>>) -> Result<Json<Value>, StatusCode> {
    if q.get("hub.verify_token") != Some(&env("STRAVA_VERIFY_TOKEN")) {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(Json(json!({ "hub.challenge": q.get("hub.challenge") })))
}

#[derive(Deserialize)]
struct Event {
    object_type: String,
    aspect_type: String,
    object_id: u64,
    owner_id: u64,
    #[serde(default)]
    updates: Value,
}

async fn event(Json(e): Json<Event>) -> StatusCode {
    if e.object_type == "activity" && e.aspect_type == "create" {
        // Strava wants a 200 within 2s, so do the work in the background.
        tokio::spawn(async move {
            if let Err(err) = handle_activity(e.owner_id, e.object_id).await {
                eprintln!("activity {}: {err}", e.object_id);
            }
        });
    }
    // Athlete revoked access on strava.com: forget their token.
    if e.object_type == "athlete" && e.updates["authorized"] == "false" {
        let _ = std::fs::remove_file(format!("{TOKENS}/{}", e.owner_id));
    }
    StatusCode::OK
}

async fn handle_activity(owner: u64, id: u64) -> reqwest::Result<()> {
    let http = reqwest::Client::new();
    let file = format!("{TOKENS}/{owner}");
    let Ok(refresh_token) = std::fs::read_to_string(&file) else {
        eprintln!("activity {id}: athlete {owner} not connected");
        return Ok(());
    };
    let tokens = oauth([
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token.trim()),
    ])
    .await?;
    if let Some(new) = tokens["refresh_token"].as_str() {
        std::fs::write(&file, new).expect("can't save refresh token");
    }
    let token = tokens["access_token"].as_str().unwrap_or_default();

    let activity: Value = http
        .get(format!("{API}/activities/{id}"))
        .bearer_auth(token)
        .send()
        .await?
        .error_for_status()?
        .json()
        .await?;
    if should_hide(&activity) {
        http.put(format!("{API}/activities/{id}"))
            .bearer_auth(token)
            .json(&json!({ "hide_from_home": true, "commute": true }))
            .send()
            .await?
            .error_for_status()?;
        eprintln!("activity {id}: hidden from feed");
    }
    Ok(())
}

fn should_hide(activity: &Value) -> bool {
    // `type` lumps Gravel/MTB rides under "Ride"; e-bike and virtual rides are separate types.
    activity["type"] == "Ride" && activity["distance"].as_f64().is_some_and(|m| m < 7000.0)
}

#[test]
fn hides_only_short_rides() {
    assert!(should_hide(&json!({ "type": "Ride", "distance": 6999.9 })));
    assert!(!should_hide(&json!({ "type": "Ride", "distance": 7000.0 })));
    assert!(!should_hide(&json!({ "type": "Run", "distance": 3000.0 })));
    assert!(!should_hide(&json!({ "type": "Ride" })));
}
