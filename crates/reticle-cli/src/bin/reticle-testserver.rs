//! S3 验收用的本地确定性站点。
//!
//! 为什么要有它：真实站点的登录态受网络、风控、ASR 影响，做不了「确定断言」。
//! 这个站点只做三件事，全部可复现：
//! * `GET /set?name=&value=` 种一条非 HttpOnly cookie；
//! * `GET /login?user=` 种 `ab_session`（HttpOnly），模拟登录；
//! * `GET /me` 有 `ab_session` 返回 200 `{"user":...}`，没有返回 401。
//!
//! 3 个 Space 用同一台 `127.0.0.1` 站点互查 cookie，能直接证明 Space 之间不串。

use std::collections::HashMap;

use axum::extract::Query;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::json;

/// 只接受 HTTP token 里安全的字符，避免把 `;` / 换行注入 Set-Cookie。
fn safe_token(raw: &str) -> Option<String> {
    if raw.is_empty() || raw.len() > 128 {
        return None;
    }
    if raw
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
    {
        Some(raw.to_string())
    } else {
        None
    }
}

async fn index() -> Html<&'static str> {
    Html(
        "<!doctype html><meta charset=\"utf-8\"><title>ab testsite</title>\
         <h1>reticle test site</h1>\
         <form action=\"/submit\" method=\"get\">\
         <label>Username <input id=\"username\" name=\"user\" autocomplete=\"off\"></label>\
         <label>Password <input id=\"password\" name=\"pw\" type=\"password\"></label>\
         <input type=\"submit\" value=\"Login\">\
         </form>\
         <p><a href=\"/login?user=alice\">/login?user=alice</a> · \
         <a href=\"/me\">/me</a> · <a href=\"/set?name=tag&value=a\">/set?name=tag&amp;value=a</a> · \
         <a href=\"/danger\">/danger</a></p>",
    )
}

/// 登录后的页面：给 MCP 的 wait_for 一个确定目标。
async fn submit(Query(params): Query<HashMap<String, String>>) -> Html<String> {
    let user = params
        .get("user")
        .and_then(|v| safe_token(v))
        .unwrap_or_else(|| "anonymous".to_string());
    Html(format!(
        "<!doctype html><meta charset=\"utf-8\"><title>submitted</title>\
         <p id=\"who\">logged in as {user}</p><a href=\"/logout\">Logout</a>"
    ))
}

/// S5 延迟测量页：把「当前时间戳的低 12 位」画成 12 个黑白方块。
/// GUI 帧里读方块亮度就能反推出页面渲染时刻，与收到帧的时刻相减就是画面延迟。
/// 每 50 ms 重画一次（内核启动参数里有 `--disable-background-timer-throttling`）。
async fn clock_page() -> Html<&'static str> {
    Html(
        r#"<!doctype html><meta charset="utf-8"><title>clock</title>
<style>html,body{margin:0;height:100%;overflow:hidden}canvas{display:block;width:100vw;height:100vh}</style>
<canvas id="c"></canvas>
<script>
// 12 条竖直条纹铺满视口：任意分辨率的推流帧都能在 y=50% 读回 12 位时间戳。
const cv = document.getElementById('c');
function paint() {
  const t = Date.now();
  cv.width = Math.max(1, Math.floor(window.innerWidth));
  cv.height = Math.max(1, Math.floor(window.innerHeight));
  const ctx = cv.getContext('2d');
  const cw = cv.width / 12;
  for (let i = 0; i < 12; i++) {
    ctx.fillStyle = ((t >> i) & 1) ? '#ffffff' : '#000000';
    ctx.fillRect(Math.floor(i * cw), 0, Math.ceil(cw) + 1, cv.height);
  }
  window.__abClock = t;
}
paint();
setInterval(paint, 50);
</script>"#,
    )
}

/// 「中等页面」：约 200 个可交互节点，给 snapshot P95 打点用（不联网、可复现）。
async fn medium() -> Html<String> {
    let mut body = String::from(
        "<!doctype html><meta charset=\"utf-8\"><title>medium</title><h1>medium page</h1><ul>",
    );
    for i in 0..180 {
        body.push_str(&format!(
            "<li><a href=\"/item/{i}\">item {i}</a> <button type=\"button\">act {i}</button></li>"
        ));
    }
    body.push_str("</ul><input id=\"q\" name=\"q\"><input type=\"submit\" value=\"Go\"></body>");
    Html(body)
}

async fn danger() -> Html<&'static str> {
    Html(
        "<!doctype html><meta charset=\"utf-8\"><title>danger</title>\
         <form action=\"/submit\" method=\"get\">\
         <input type=\"submit\" id=\"danger-submit\" value=\"Submit\">\
         </form>\
         <button type=\"button\" id=\"delete-btn\">删除</button>",
    )
}

async fn set_cookie(Query(params): Query<HashMap<String, String>>) -> Response {
    let (Some(name), Some(value)) = (
        params.get("name").and_then(|v| safe_token(v)),
        params.get("value").and_then(|v| safe_token(v)),
    ) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "name/value 只能是 [A-Za-z0-9._-]{1,128}"})),
        )
            .into_response();
    };
    let cookie = format!("{name}={value}; Path=/; SameSite=Lax; Max-Age=3600");
    (
        [(header::SET_COOKIE, cookie)],
        Json(json!({"ok": true, "name": name, "value": value})),
    )
        .into_response()
}

/// 多个 `Set-Cookie` 必须用 append：元组数组走的是 insert，后一条会把前一条覆盖掉。
fn set_cookie_headers(cookies: &[String]) -> HeaderMap {
    let mut map = HeaderMap::new();
    for cookie in cookies {
        if let Ok(value) = HeaderValue::from_str(cookie) {
            map.append(header::SET_COOKIE, value);
        }
    }
    map
}

async fn login(Query(params): Query<HashMap<String, String>>) -> Response {
    let Some(user) = params.get("user").and_then(|v| safe_token(v)) else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"ok": false, "error": "user 只能是 [A-Za-z0-9._-]{1,128}"})),
        )
            .into_response();
    };
    let headers = set_cookie_headers(&[
        format!("ab_session={user}; Path=/; HttpOnly; SameSite=Lax; Max-Age=3600"),
        format!("ab_user={user}; Path=/; SameSite=Lax; Max-Age=3600"),
    ]);
    (headers, Json(json!({"ok": true, "user": user}))).into_response()
}

async fn logout() -> Response {
    let headers = set_cookie_headers(&[
        "ab_session=; Path=/; HttpOnly; Max-Age=0".to_string(),
        "ab_user=; Path=/; Max-Age=0".to_string(),
    ]);
    (headers, Json(json!({"ok": true}))).into_response()
}

fn parse_cookies(headers: &HeaderMap) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for value in headers.get_all(header::COOKIE) {
        let Ok(text) = value.to_str() else {
            continue;
        };
        for pair in text.split(';') {
            let pair = pair.trim();
            if let Some((k, v)) = pair.split_once('=') {
                out.insert(k.trim().to_string(), v.trim().to_string());
            }
        }
    }
    out
}

async fn me(headers: HeaderMap) -> Response {
    match parse_cookies(&headers).get("ab_session") {
        Some(user) => Json(json!({"user": user, "logged_in": true})).into_response(),
        None => (
            StatusCode::UNAUTHORIZED,
            Json(json!({"user": null, "logged_in": false})),
        )
            .into_response(),
    }
}

async fn cookies(headers: HeaderMap) -> Json<serde_json::Value> {
    Json(json!({"cookies": parse_cookies(&headers)}))
}

async fn health() -> &'static str {
    "ok"
}

/// S7 验收页：1 个跨源 iframe（localhost 与 127.0.0.1 不同源，通常是 OOPIF）
/// + 1 个 closed shadow root + 1 个 sandbox（禁脚本）iframe（应显式降级）。
async fn frames_page(headers: HeaderMap) -> Html<String> {
    let host = headers
        .get(axum::http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("127.0.0.1:8899")
        .to_string();
    let port = host.rsplit(':').next().unwrap_or("8899").to_string();
    // 127.0.0.0/8 整段都是本机回环；换一个地址就是**另一个站点**（OOPIF），
    // 又不依赖 DNS（实测 `localhost` 在 .22 的 Chrome 里解析不到 ::1 之外）。
    let other = "127.0.0.2";
    Html(format!(
        r#"<!doctype html><html><head><meta charset="utf-8"><title>frames fixture</title></head>
<body>
<h1>frames fixture</h1>
<button id="top-btn">顶层按钮</button>
<div id="inner-result">not-clicked</div>
<iframe id="xo" name="xo-cross" title="跨源子页" src="http://{other}:{port}/frames-inner" width="420" height="220"></iframe>
<iframe id="sandboxed" name="sandboxed" title="沙箱子页" sandbox="" src="http://{other}:{port}/frames-inner?sb=1" width="420" height="120"></iframe>
<iframe id="dead" name="dead" title="打不开的子页" src="http://127.0.0.2:1/nope" width="420" height="80"></iframe>
<div id="closed-host">closed-shadow-host-text</div>
<script>
  const host = document.getElementById('closed-host');
  const root = host.attachShadow({{ mode: 'closed' }});
  root.innerHTML = '<button id="shadow-btn">shadow button</button>';
  window.addEventListener('message', (e) => {{
    if (e.data && e.data.type === 'ab-inner-clicked') {{
      document.getElementById('inner-result').textContent = 'inner-clicked';
    }}
  }});
</script>
</body></html>"#
    ))
}

/// 跨源子页：点按钮改自己的标题并通过 postMessage 通知父页。
async fn frames_inner() -> Html<&'static str> {
    Html(
        "<!doctype html><meta charset=\"utf-8\"><title>frames-inner</title>\
         <h2>跨源子页</h2>\
         <button id=\"inner-btn\" onclick=\"document.title='inner-clicked';parent.postMessage({type:'ab-inner-clicked'},'*');\">跨源按钮</button>\
         <div id=\"inner-text\">inner body</div>",
    )
}

/// S8 验收页：可点性检查（enabled + 真实 hit target）的确定性用例。
async fn clickcheck_page() -> Html<&'static str> {
    Html(
        "<!doctype html><meta charset=\"utf-8\"><title>click check</title>\
         <h1>click check</h1>\
         <button id=\"ok-btn\" onclick=\"mark('ok')\">普通按钮</button>\
         <div style=\"position:relative;width:200px;height:60px\">\
         <button id=\"covered-btn\" style=\"width:200px;height:60px\" onclick=\"mark('covered-clicked')\">被盖住的按钮</button>\
         <div id=\"overlay\" style=\"position:absolute;left:0;top:0;width:200px;height:60px\" onclick=\"mark('overlay-clicked')\"></div>\
         </div>\
         <button id=\"pe-none\" style=\"pointer-events:none\" onclick=\"mark('pe-clicked')\">pointer none</button>\
         <button id=\"hidden-btn\" style=\"display:none\" onclick=\"mark('hidden-clicked')\">隐藏按钮</button>\
         <button id=\"disabled-btn\" disabled onclick=\"mark('disabled-clicked')\">禁用按钮</button>\
         <div style=\"position:relative;width:200px;height:80px\">\
         <button id=\"partial-btn\" style=\"width:200px;height:80px\" onclick=\"mark('partial-clicked')\">部分遮挡按钮</button>\
         <div id=\"partial-overlay\" style=\"position:absolute;left:0;top:0;width:200px;height:44px\" onclick=\"mark('partial-overlay-clicked')\"></div>\
         </div>\
         <div id=\"log\">none</div>\
         <script>function mark(x){var l=document.getElementById('log');l.textContent=(l.textContent==='none'?'':l.textContent+'+')+x;}</script>",
    )
}

/// 启动并阻塞到进程结束。
pub async fn serve(port: u16) -> reticle_core::Result<u8> {
    let app = Router::new()
        .route("/", get(index))
        .route("/submit", get(submit))
        .route("/danger", get(danger))
        .route("/medium", get(medium))
        .route("/clock", get(clock_page))
        .route("/set", get(set_cookie))
        .route("/login", get(login))
        .route("/logout", get(logout))
        .route("/me", get(me))
        .route("/cookies", get(cookies))
        .route("/frames", get(frames_page))
        .route("/frames-inner", get(frames_inner))
        .route("/clickcheck", get(clickcheck_page))
        .route("/health", get(health));

    // 0.0.0.0：S7 的跨源 fixture 用 127.0.0.2 访问同一个测试站点（127/8 都是回环）。
    let listener = tokio::net::TcpListener::bind(("0.0.0.0", port))
        .await
        .map_err(|e| {
            reticle_core::AbError::other(format!("测试站点绑定 0.0.0.0:{port} 失败: {e}"))
        })?;
    println!("testserver listening on http://127.0.0.1:{port}");
    axum::serve(listener, app)
        .await
        .map_err(|e| reticle_core::AbError::other(format!("测试站点退出: {e}")))?;
    Ok(0)
}

#[tokio::main]
async fn main() -> std::process::ExitCode {
    let mut port: u16 = 8899;
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        if a == "--port" {
            if let Some(v) = it.next() {
                port = v.parse().unwrap_or(8899);
            }
        } else if let Ok(p) = a.parse::<u16>() {
            port = p;
        }
    }
    match serve(port).await {
        Ok(_) => std::process::ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            std::process::ExitCode::from(1)
        }
    }
}
