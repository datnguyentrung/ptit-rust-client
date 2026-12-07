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

fn env_str(key: &str, default: &str) -> String {
    env::var(key)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| default.to_owned())
}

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
        [mode] if mode == "--live" || mode == "--live-once" => run_live(client).await,
        _ => Err("Usage: cargo run -- [--mock | --live | --live-once]".into()),
    }
}

async fn run_live(client: Client) -> Result<(), AnyError> {
    let live_url = env_str(
        "LIVE_URL",
        "https://dkmh.ptit.edu.vn/api/dkmh/w-xulydkmhsinhvien",
    );
    let interval_ms = number("INTERVAL_MS", 1000, 100, 60000)?;
    let seconds = number("DURATION_SECONDS", 60, 1, 600)?;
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

    let mut ticker = time::interval(Duration::from_millis(interval_ms));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let deadline = Instant::now() + Duration::from_secs(seconds);

    let mut tasks = JoinSet::new();
    let (mut round, mut sent, mut ok, mut failed, mut skipped) = (0u64, 0u64, 0u64, 0u64, 0u64);
    let mut succeeded = false;

    println!(
        "LIVE LOOP | interval={interval_ms}ms | duration={seconds}s | max_in_flight={max_in_flight}"
    );

    loop {
        tokio::select! {
            biased;
            _ = time::sleep_until(deadline) => {
                println!("Hết thời gian chạy ({seconds}s).");
                break;
            }
            Some(result) = tasks.join_next(), if !tasks.is_empty() => {
                if matches!(result, Ok(true)) {
                    ok += 1;
                    succeeded = true;
                    tasks.abort_all();
                    break;
                } else {
                    failed += 1;
                }
            }
            _ = ticker.tick() => {
                let available_slots = max_in_flight.saturating_sub(tasks.len());
                if available_slots == 0 {
                    skipped += max_in_flight as u64;
                    println!("--- Đang đầy {max_in_flight} luồng chưa phản hồi, bỏ qua nhịp này ---");
                    continue;
                }

                round += 1;
                println!("--- Round #{round:04} | Sending {available_slots} concurrent real requests... ---");

                for req_id in 1..=available_slots {
                    sent += 1;
                    let client = client.clone();
                    let token = token.clone();
                    let cookie = cookie.clone();
                    let live_url = live_url.clone();

                    tasks.spawn(async move {
                        let started = Instant::now();
                        let res = client
                            .post(&live_url)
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
                                        let is_ok = status.is_success()
                                            && v["result"].as_bool() == Some(true)
                                            && v["data"]["is_thanh_cong"].as_bool() == Some(true);
                                        println!(
                                            "#{req_id:02} | HTTP {status} | {} | {elapsed} ms | {}",
                                            if is_ok { "OK" } else { "FAIL" },
                                            v["data"]["thong_bao_loi"]
                                        );
                                        is_ok
                                    }
                                    Err(e) => {
                                        println!(
                                            "#{req_id:02} | HTTP {status} | PARSE ERR ({e}) | {elapsed} ms"
                                        );
                                        false
                                    }
                                }
                            }
                            Err(e) => {
                                println!(
                                    "#{req_id:02} | REQ ERR ({e}) | {} ms",
                                    started.elapsed().as_millis()
                                );
                                false
                            }
                        }
                    });
                }
            }
        }
    }

    if !succeeded {
        while let Some(result) = tasks.join_next().await {
            if matches!(result, Ok(true)) {
                ok += 1;
            } else {
                failed += 1;
            }
        }
    }

    println!(
        "LIVE SUMMARY | rounds={round} | sent={sent} | success={ok} | failed={failed} | skipped={skipped}"
    );
    if ok == 0 {
        return Err("No request succeeded; check the portal or response logs".into());
    }
    println!("API reports success. Verify the registered class in the official portal.");
    Ok(())
}

async fn mock_handler(Json(payload): Json<Value>) -> Json<Value> {
    let valid = payload == body();
    Json(json!({
        "result": true,
        "code": 200,
        "data": {
            "is_thanh_cong": false,
            "thong_bao_loi": if valid {
                "Nhóm tổ đã hết sĩ số. Vui lòng chọn nhóm tổ khác."
            } else {
                "Invalid body"
            },
            "mock": true
        }
    }))
}

async fn run_mock(client: Client) -> Result<(), AnyError> {
    let interval_ms = number("INTERVAL_MS", 1000, 100, 60000)?;
    let seconds = number("DURATION_SECONDS", 60, 1, 60)?;
    let max_in_flight = number("MAX_IN_FLIGHT", 4, 1, 8)? as usize;
    let api_path = env_str("API_PATH", "/api/dkmh/w-xulydkmhsinhvien");
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}{}", listener.local_addr()?, api_path);
    let app = Router::new().route(&api_path, post(mock_handler));
    let server = tokio::spawn(async move { axum::serve(listener, app).await });

    let mut ticker = time::interval(Duration::from_millis(interval_ms));
    ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);
    let deadline = Instant::now() + Duration::from_secs(seconds);

    let mut tasks = JoinSet::new();
    let (mut round, mut sent, mut ok, mut failed, mut skipped) = (0u64, 0u64, 0u64, 0u64, 0u64);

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
                let available_slots = max_in_flight.saturating_sub(tasks.len());
                if available_slots == 0 {
                    skipped += max_in_flight as u64;
                    continue;
                }
                round += 1;
                println!("--- Round #{round:04} | Sending {available_slots} concurrent requests... ---");

                for req_id in 1..=available_slots {
                    sent += 1;
                    let c = client.clone();
                    let u = url.clone();
                    tasks.spawn(async move {
                        let started = Instant::now();
                        let res = c.post(u).json(&body()).send().await;
                        match res {
                            Ok(response) => {
                                let status = response.status();
                                let raw = response.text().await.unwrap_or_default();
                                let elapsed = started.elapsed().as_millis();
                                let parsed: Result<Value, _> = serde_json::from_str(&raw);

                                match parsed {
                                    Ok(v) => {
                                        let success = status.is_success()
                                            && v["result"].as_bool() == Some(true)
                                            && v["data"]["is_thanh_cong"].as_bool() == Some(true);
                                        println!(
                                            "#{req_id:02} | HTTP {status} | {} | {elapsed} ms | {}",
                                            if success { "OK" } else { "FAIL" },
                                            v["data"]["thong_bao_loi"]
                                        );
                                        success
                                    }
                                    Err(e) => {
                                        println!(
                                            "#{req_id:02} | HTTP {status} | PARSE ERR ({e}) | {elapsed} ms"
                                        );
                                        false
                                    }
                                }
                            }
                            Err(e) => {
                                println!(
                                    "#{req_id:02} | REQ ERR ({e}) | {} ms",
                                    started.elapsed().as_millis()
                                );
                                false
                            }
                        }
                    });
                }
            }
        }
    }

    while let Some(result) = tasks.join_next().await {
        if matches!(result, Ok(true)) {
            ok += 1;
        } else {
            failed += 1;
        }
    }
    server.abort();
    println!(
        "LOCAL MOCK SUMMARY | rounds={round} | sent={sent} | success={ok} | failed={failed} | skipped={skipped}"
    );
    Ok(())
}
