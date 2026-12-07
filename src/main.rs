use axum::{routing::post, Json, Router};
use reqwest::{redirect::Policy, Client};
use serde_json::{json, Value};
use std::{env, error::Error, time::Duration};
use tokio::{
    net::TcpListener,
    task::JoinSet,
    time::{self, Instant, MissedTickBehavior},
};

type AnyError = Box<dyn Error + Send + Sync>;
const LIVE_URL: &str = "https://dkmh.ptit.edu.vn/api/dkmh/w-xulydkmhsinhvien";
const PATH: &str = "/api/dkmh/w-xulydkmhsinhvien";

fn body() -> Value {
    json!({"filter": {"id_to_hoc": "-9105041935076028014", "sv_nganh": 1, "is_checked": true}})
}

fn number(key: &str, default: u64, min: u64, max: u64) -> Result<u64, AnyError> {
    let n = match env::var(key) {
        Ok(v) => v.parse::<u64>()?,
        Err(env::VarError::NotPresent) => default,
        Err(e) => return Err(e.into()),
    };
    if !(min..=max).contains(&n) {
        return Err(format!("{key} must be between {min} and {max}").into());
    }
    Ok(n)
}

fn secret(key: &str) -> Result<String, AnyError> {
    let value = env::var(key)?.trim().to_owned();
    if value.is_empty() {
        return Err(format!("Set {key} in .env").into());
    }
    Ok(value)
}

#[tokio::main]
async fn main() -> Result<(), AnyError> {
    dotenvy::dotenv().ok();
    let timeout = number("REQUEST_TIMEOUT_MS", 5000, 100, 30000)?;
    let client = Client::builder()
        .timeout(Duration::from_millis(timeout))
        .redirect(Policy::none())
        .build()?;
    let args: Vec<String> = env::args().skip(1).collect();
    match args.as_slice() {
        [] => run_mock(client).await,
        [mode] if mode == "--mock" => run_mock(client).await,
        [mode] if mode == "--live-once" => run_live_once(client).await,
        _ => Err("Usage: cargo run -- [--mock | --live-once]".into()),
    }
}

// One intentional live mutation. No retry, loop, or redirects.
async fn run_live_once(client: Client) -> Result<(), AnyError> {
    if LIVE_URL.is_empty() {
        return Err("Set LIVE_URL before running --live-once".into());
    }

    let max_in_flight = number("MAX_IN_FLIGHT", 4, 1, 8)? as usize;
    let raw_token = secret("ACCESS_TOKEN")?;
    let token = raw_token
        .strip_prefix("Bearer ")
        .unwrap_or(&raw_token)
        .to_owned();

    let session = env::var("SESSION_ID")
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty());
    if let Some(ref s) = session {
        if s.contains(';') || s.chars().any(char::is_whitespace) {
            return Err("SESSION_ID must be just the session identifier".into());
        }
    }
    let cookie = match session {
        Some(s) => format!("ASP.NET_SessionId={s}; dkmh_truong=BCVT"),
        None => "dkmh_truong=BCVT".to_owned(),
    };

    println!("Sending {max_in_flight} concurrent real requests...");

    let mut tasks = JoinSet::new();
    for id in 1..=max_in_flight {
        let client = client.clone();
        let token = token.clone();
        let cookie = cookie.clone();

        tasks.spawn(async move {
            let started = Instant::now();
            let res = client
                .post(LIVE_URL)
                .bearer_auth(&token)
                .header("Accept", "application/json, text/plain, */*")
                .header("Cookie", &cookie)
                .header("Origin", "https://dkmh.ptit.edu.vn")
                .header("Referer", "https://dkmh.ptit.edu.vn/course-registration/")
                .json(&body())
                .send()
                .await;

            match res {
                Ok(response) => {
                    let status = response.status();
                    let raw = response.text().await.unwrap_or_default();
                    let elapsed = started.elapsed().as_millis();
                    let parsed: Result<Value, _> = serde_json::from_str(&raw);

                    match parsed {
                        Ok(v) => {
                            let ok = status.is_success()
                                && v["result"].as_bool() == Some(true)
                                && v["data"]["is_thanh_cong"].as_bool() == Some(true);
                            println!(
                                "#{id:02} | HTTP {status} | {} | {elapsed} ms | {}",
                                if ok { "OK" } else { "FAIL" },
                                v["data"]["thong_bao_loi"]
                            );
                            ok
                        }
                        Err(e) => {
                            println!("#{id:02} | HTTP {status} | PARSE ERR ({e}) | {elapsed} ms");
                            false
                        }
                    }
                }
                Err(e) => {
                    println!(
                        "#{id:02} | REQ ERR ({e}) | {} ms",
                        started.elapsed().as_millis()
                    );
                    false
                }
            }
        });
    }

    let (mut ok, mut failed) = (0usize, 0usize);
    while let Some(result) = tasks.join_next().await {
        if matches!(result, Ok(true)) {
            ok += 1;
        } else {
            failed += 1;
        }
    }

    println!("LIVE BURST SUMMARY | sent={max_in_flight} | success={ok} | failed={failed}");
    if ok == 0 {
        return Err("No request succeeded; check the portal or response logs".into());
    }
    Ok(())
}

async fn mock_handler(Json(payload): Json<Value>) -> Json<Value> {
    let valid = payload == body();
    Json(json!({"result": true, "code": 200, "data": {
        "is_thanh_cong": valid, "thong_bao_loi": if valid { "" } else { "Invalid body" },
        "mock": true
    }}))
}

// A private mock server on loopback; no configurable remote target and no credentials.
async fn run_mock(client: Client) -> Result<(), AnyError> {
    let interval_ms = number("INTERVAL_MS", 1000, 100, 60000)?;
    let seconds = number("DURATION_SECONDS", 60, 1, 60)?;
    let max_in_flight = number("MAX_IN_FLIGHT", 4, 1, 8)? as usize;
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}{}", listener.local_addr()?, PATH);
    let app = Router::new().route(PATH, post(mock_handler));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });
    let mut ticker = time::interval(Duration::from_millis(interval_ms));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let deadline = Instant::now() + Duration::from_secs(seconds);
    let mut tasks = JoinSet::new();
    let (mut sent, mut ok, mut failed, mut skipped) = (0u64, 0u64, 0u64, 0u64);
    println!(
        "LOCAL MOCK | interval={interval_ms}ms | duration={seconds}s | concurrency={max_in_flight}"
    );
    loop {
        tokio::select! {
            biased;
            _ = time::sleep_until(deadline) => break,
            Some(result) = tasks.join_next(), if !tasks.is_empty() => {
                if matches!(result, Ok(true)) { ok += 1; } else { failed += 1; }
            }
            _ = ticker.tick() => {
                if tasks.len() >= max_in_flight { skipped += 1; continue; }
                sent += 1;
                let id = sent;
                let c = client.clone();
                let u = url.clone();
                tasks.spawn(async move {
                    let start = Instant::now();
                    let result = async {
                        let r = c.post(u).json(&body()).send().await?;
                        let status = r.status();
                        let v: Value = r.json().await?;
                        Ok::<bool, reqwest::Error>(status.is_success() && v["data"]["is_thanh_cong"].as_bool() == Some(true))
                    }.await;
                    let success = matches!(result, Ok(true));
                    println!("#{id:04} | {} | {} ms", if success { "OK" } else { "FAIL" }, start.elapsed().as_millis());
                    success
                });
            }
        }
    }
    // Stop scheduling after the deadline; allow in-flight requests to finish.
    while let Some(result) = tasks.join_next().await {
        if matches!(result, Ok(true)) {
            ok += 1;
        } else {
            failed += 1;
        }
    }
    server.abort();
    println!(
        "LOCAL MOCK SUMMARY | sent={sent} | success={ok} | failed={failed} | skipped={skipped}"
    );
    Ok(())
}
