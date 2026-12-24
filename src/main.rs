use axum::{
    Form, Json, Router,
    extract::Query,
    http::{
        HeaderMap, StatusCode,
        header::{COOKIE, SET_COOKIE},
    },
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::HashMap, fs, io::Read};

const API: &str = "https://www.strava.com/api/v3";
// Everything is a small file named by athlete id (or session id), under the working dir.
const TOKENS: &str = "tokens"; // refresh token
const LIMITS: &str = "limits"; // km below which rides are hidden
const SESSIONS: &str = "sessions"; // session id -> athlete id
const DEFAULT_KM: f64 = 7.0;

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
    for dir in [TOKENS, LIMITS, SESSIONS] {
        fs::create_dir_all(dir).expect("can't create data dir");
    }
    let app = Router::new()
        .route("/", get(index))
        .route("/callback", get(callback))
        .route("/settings", post(save))
        .route("/logout", post(logout))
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
    match res {
        Ok(r) => {
            let (status, body) = (r.status(), r.text().await.unwrap_or_default());
            // A 400 "already exists" on restart is expected: Strava allows one subscription per app.
            if status.is_success() || body.contains("already exists") {
                println!("subscription: {status} {body}");
            } else {
                eprintln!("subscription failed: {status} {body}");
            }
        }
        Err(e) => eprintln!("subscription failed: {e:?}"),
    }
}

// `sign` is what the kilometre marker shows: a distance, or the settings input.
fn page(heading: &str, body: &str, sign: &str) -> Html<String> {
    Html(
        include_str!("page.html")
            .replace("{heading}", heading)
            .replace("{sign}", sign)
            .replace("{body}", body),
    )
}

// Session ids come from the cookie and become file names: accept only what new_session makes.
// ponytail: sessions never expire; add a timestamp check if that ever matters.
fn sid(headers: &HeaderMap) -> Option<&str> {
    let sid = headers
        .get(COOKIE)?
        .to_str()
        .ok()?
        .split("; ")
        .find_map(|c| c.strip_prefix("sid="))?;
    valid_sid(sid).then_some(sid)
}

fn valid_sid(sid: &str) -> bool {
    sid.len() == 32 && sid.bytes().all(|b| b.is_ascii_hexdigit())
}

fn new_session(athlete: u64) -> String {
    let mut bytes = [0u8; 16];
    fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .expect("can't read /dev/urandom");
    let sid: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    fs::write(format!("{SESSIONS}/{sid}"), athlete.to_string()).expect("can't save session");
    sid
}

// Logged in and still connected (revoking on strava.com deletes the token).
fn athlete(headers: &HeaderMap) -> Option<u64> {
    let id: u64 = fs::read_to_string(format!("{SESSIONS}/{}", sid(headers)?))
        .ok()?
        .parse()
        .ok()?;
    fs::exists(format!("{TOKENS}/{id}")).ok()?.then_some(id)
}

fn cookie(value: &str, max_age: u32) -> [(axum::http::HeaderName, String); 1] {
    let secure = if dev() { "" } else { "; Secure" };
    [(
        SET_COOKIE,
        format!("sid={value}; Path=/; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}"),
    )]
}

fn limit_km(athlete: u64) -> f64 {
    fs::read_to_string(format!("{LIMITS}/{athlete}"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(DEFAULT_KM)
}

fn parse_km(s: &str) -> Option<f64> {
    s.trim()
        .parse()
        .ok()
        .filter(|km: &f64| (0.0..=1000.0).contains(km))
}

async fn index(headers: HeaderMap, Query(q): Query<HashMap<String, String>>) -> Html<String> {
    if let Some(id) = athlete(&headers) {
        let note = if q.contains_key("saved") {
            r#"<span class="ok">&#10003;</span> gespeichert"#
        } else if q.contains_key("invalid") {
            "nimm was zwischen 0 und 1000 km."
        } else {
            ""
        };
        return settings(id, note);
    }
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
    page(
        "ich sag nein zum valenbispam",
        &format!(
            r#"<p>logg dich mit strava ein und waehle eine distanz aus. kuerzere radfahrten werden gemuted, sodass sie nicht in arthurs feed landen. sie werden auch als commutes markiert.</p>
<a class="btn" href="{url}">logg dich mit strava ein und gib mir deine daten</a>"#
        ),
        &DEFAULT_KM.to_string(),
    )
}

fn settings(athlete: u64, note: &str) -> Html<String> {
    let km = limit_km(athlete);
    page(
        "deine kurzen fahrten",
        &format!(
            r#"<p>stell auf 0 ein um keine fahrten mehr zu verstecken.</p>
<form id="s" method="post" action="/settings">
<label for="km">stell jz ein junge</label><br>
<button class="btn">speichern</button> <span role="status">{note}</span>
</form>
<p class="muted">um deine strava daten nicht mehr mit mir zu teilen, revoke den zugriff in deinen <a href="https://www.strava.com/settings/apps">strava settings</a>.</p>
<form method="post" action="/logout"><button class="link">ausloggen</button></form>"#
        ),
        &format!(
            r#"<span class="hint" aria-hidden="true">hier einstellen<svg viewBox="0 0 80 60"><path d="M6 4c4 22 26 40 64 44"/><path d="M58 38l13 10-15 6"/></svg></span><input id="km" name="km" form="s" type="number" inputmode="decimal" min="0" max="1000" step="0.1" value="{km}" aria-label="Hide rides shorter than, in km" required>"#
        ),
    )
}

// Answers with a redirect, not a page, so reloading or leaving doesn't offer to resubmit the form.
// CSRF: the session cookie is SameSite=Lax, so other sites can't POST with it.
async fn save(headers: HeaderMap, Form(form): Form<HashMap<String, String>>) -> Response {
    let Some(id) = athlete(&headers) else {
        return Redirect::to("/").into_response();
    };
    let Some(km) = form.get("km").and_then(|s| parse_km(s)) else {
        println!("athlete {id}: rejected limit {:?}", form.get("km"));
        return Redirect::to("/?invalid").into_response();
    };
    println!("athlete {id}: limit {} -> {km} km", limit_km(id));
    fs::write(format!("{LIMITS}/{id}"), km.to_string()).expect("can't save limit");
    Redirect::to("/?saved").into_response()
}

async fn logout(headers: HeaderMap) -> Response {
    if let Some(sid) = sid(&headers) {
        if let Some(id) = athlete(&headers) {
            println!("athlete {id}: logged out");
        }
        let _ = fs::remove_file(format!("{SESSIONS}/{sid}"));
    }
    (cookie("", 0), Redirect::to("/")).into_response()
}

// ponytail: no OAuth `state` check. The token is filed under whichever athlete Strava says
// authorized, so a forged callback can at worst log you into the forger's account.
async fn callback(Query(q): Query<HashMap<String, String>>) -> Response {
    let retry = r#"<a class="btn" href="/">nochmal probieren</a>"#;
    let (Some(code), Some(scope)) = (q.get("code"), q.get("scope")) else {
        println!("login: no access granted: {:?}", q.get("error"));
        return page(
            "keinen zugriff gegranted",
            &format!("<p>das hat nicht geklappt</p>{retry}"),
            "?",
        )
        .into_response();
    };
    let granted: Vec<&str> = scope.split(',').collect();
    if !["activity:read_all", "activity:write"]
        .iter()
        .all(|s| granted.contains(s))
    {
        println!("login: missing permissions, granted {scope}");
        return page(
            "keine permissions",
            &format!(
                "<p>lass alle chekboxen gechecked auf dem strava screen sonst kann ich deine daten nicht farmen.</p>{retry}"
            ),
            "?",
        )
        .into_response();
    }
    let res = oauth([("grant_type", "authorization_code"), ("code", code)]).await;
    match res.map(|t| {
        (
            t["athlete"]["id"].as_u64(),
            t["refresh_token"].as_str().map(String::from),
            format!(
                "{} {}",
                t["athlete"]["firstname"].as_str().unwrap_or_default(),
                t["athlete"]["lastname"].as_str().unwrap_or_default()
            ),
        )
    }) {
        Ok((Some(id), Some(token), name)) => {
            println!("athlete {id}: logged in as {name}");
            fs::write(format!("{TOKENS}/{id}"), token).expect("can't save refresh token");
            (cookie(&new_session(id), 31_536_000), Redirect::to("/")).into_response()
        }
        other => {
            eprintln!("login: token exchange failed: {:?}", other.err());
            page(
                "ka bro",
                &format!("<p>verbindung zu strava fehlgeschlagen.</p>{retry}"),
                "?",
            )
            .into_response()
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
    println!(
        "webhook: {} {} {} by athlete {} {}",
        e.object_type, e.aspect_type, e.object_id, e.owner_id, e.updates
    );
    if e.object_type == "activity" && e.aspect_type == "create" {
        // Strava wants a 200 within 2s, so do the work in the background.
        tokio::spawn(async move {
            if let Err(err) = handle_activity(e.owner_id, e.object_id).await {
                eprintln!("activity {}: {err:?}", e.object_id);
            }
        });
    }
    // Athlete revoked access on strava.com: forget them.
    if e.object_type == "athlete" && e.updates["authorized"] == "false" {
        println!("athlete {}: revoked access, forgotten", e.owner_id);
        for dir in [TOKENS, LIMITS] {
            let _ = fs::remove_file(format!("{dir}/{}", e.owner_id));
        }
    }
    StatusCode::OK
}

async fn handle_activity(owner: u64, id: u64) -> reqwest::Result<()> {
    let http = reqwest::Client::new();
    let file = format!("{TOKENS}/{owner}");
    let Ok(refresh_token) = fs::read_to_string(&file) else {
        println!("activity {id}: athlete {owner} not connected");
        return Ok(());
    };
    let tokens = oauth([
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token.trim()),
    ])
    .await?;
    if let Some(new) = tokens["refresh_token"].as_str() {
        fs::write(&file, new).expect("can't save refresh token");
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
    let limit = limit_km(owner);
    let hide = should_hide(&activity, limit);
    println!(
        "activity {id}: athlete {owner}, {} {} m, limit {limit} km -> {}",
        activity["type"],
        activity["distance"],
        if hide { "hiding" } else { "keeping" }
    );
    if hide {
        http.put(format!("{API}/activities/{id}"))
            .bearer_auth(token)
            .json(&json!({ "hide_from_home": true, "commute": true }))
            .send()
            .await?
            .error_for_status()?;
        println!("activity {id}: hidden from feed");
    }
    Ok(())
}

fn should_hide(activity: &Value, limit_km: f64) -> bool {
    // `type` lumps Gravel/MTB rides under "Ride"; e-bike and virtual rides are separate types.
    activity["type"] == "Ride"
        && activity["distance"]
            .as_f64()
            .is_some_and(|m| m < limit_km * 1000.0)
}

#[test]
fn hides_only_short_rides() {
    assert!(should_hide(
        &json!({ "type": "Ride", "distance": 6999.9 }),
        7.0
    ));
    assert!(!should_hide(
        &json!({ "type": "Ride", "distance": 7000.0 }),
        7.0
    ));
    assert!(should_hide(
        &json!({ "type": "Ride", "distance": 9000.0 }),
        10.0
    ));
    assert!(!should_hide(
        &json!({ "type": "Ride", "distance": 10.0 }),
        0.0
    ));
    assert!(!should_hide(
        &json!({ "type": "Run", "distance": 3000.0 }),
        7.0
    ));
    assert!(!should_hide(&json!({ "type": "Ride" }), 7.0));
}

#[test]
fn rejects_bad_input() {
    assert_eq!(parse_km(" 7.5 "), Some(7.5));
    assert_eq!(parse_km("0"), Some(0.0));
    for bad in ["-1", "NaN", "inf", "1e9", "seven", ""] {
        assert_eq!(parse_km(bad), None, "{bad}");
    }
    assert!(valid_sid("0123456789abcdef0123456789abcdef"));
    assert!(!valid_sid("../tokens/123456789012345678901234"));
    assert!(!valid_sid("abc"));
}
