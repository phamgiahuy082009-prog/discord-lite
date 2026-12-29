use gloo_net::http::Request;
use gloo_timers::callback::Interval;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use wasm_bindgen::closure::Closure;
use wasm_bindgen::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{MessageEvent, WebSocket};

const API: &str = "https://discord.com/api/v10";
const GATEWAY: &str = "wss://gateway.discord.gg/?v=10&encoding=json";

#[wasm_bindgen(start)]
pub fn start() {
    console_error_panic_hook::set_once();
}

#[derive(Serialize, Deserialize)]
pub struct GuildOut {
    pub id: String,
    pub name: String,
    pub icon_url: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct ChannelOut {
    pub id: String,
    pub name: String,
    pub kind: u32,
    pub position: i32,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct MessageOut {
    pub id: String,
    pub channel_id: String,
    pub author_name: String,
    pub content: String,
    pub timestamp: String,
    pub avatar_url: Option<String>,
}

fn auth_header(token: &str) -> String {
    format!("Bot {}", token)
}

#[wasm_bindgen]
pub async fn fetch_guilds(token: String) -> Result<String, JsValue> {
    let resp = Request::get(&format!("{}/users/@me/guilds", API))
        .header("Authorization", &auth_header(&token))
        .send()
        .await
        .map_err(|e| JsValue::from_str(&e.to_string()))?;

    if !resp.ok() {
        return Err(JsValue::from_str(&format!("HTTP {}", resp.status())));
    }

    let raw: Vec<Value> = resp.json().await.map_err(|e| JsValue::from_str(&e.to_string()))?;
    let guilds: Vec<GuildOut> = raw
        .iter()
        .filter_map(|g| {
            let id = g["id"].as_str()?.to_string();
            let name = g["name"].as_str()?.to_string();
            let icon = g["icon"].as_str().map(|h| {
                format!("https://cdn.discordapp.com/icons/{}/{}.png?size=128", id, h)
            });
            Some(GuildOut { id, name, icon_url: icon })
        })
        .collect();

    Ok(serde_json::to_string(&guilds).unwrap())
}

#[wasm_bindgen]
pub async fn fetch_channels(token: String, guild_id: String) -> Result<String, JsValue> {
    let resp = Request::get(&format!("{}/guilds/{}/channels", API, guild_id))
        .header("Authorization", &auth_header(&token))
        .send()
        .await
        .map_err(|e| JsValue::from_str(&e.to_string()))?;

    if !resp.ok() {
        return Err(JsValue::from_str(&format!("HTTP {}", resp.status())));
    }

    let raw: Vec<Value> = resp.json().await.map_err(|e| JsValue::from_str(&e.to_string()))?;
    let mut channels: Vec<ChannelOut> = raw
        .iter()
        .filter_map(|c| {
            let kind = c["type"].as_u64()? as u32;
            if kind != 0 { return None; }
            Some(ChannelOut {
                id: c["id"].as_str()?.to_string(),
                name: c["name"].as_str()?.to_string(),
                kind,
                position: c["position"].as_i64().unwrap_or(0) as i32,
            })
        })
        .collect();
    channels.sort_by_key(|c| c.position);

    Ok(serde_json::to_string(&channels).unwrap())
}

fn parse_message(v: &Value) -> Option<MessageOut> {
    let author = &v["author"];
    let id = author["id"].as_str().unwrap_or("");
    let avatar = author["avatar"].as_str().map(|h| {
        format!("https://cdn.discordapp.com/avatars/{}/{}.png?size=64", id, h)
    });
    Some(MessageOut {
        id: v["id"].as_str()?.to_string(),
        channel_id: v["channel_id"].as_str()?.to_string(),
        author_name: author["username"].as_str()?.to_string(),
        content: v["content"].as_str().unwrap_or("").to_string(),
        timestamp: v["timestamp"].as_str().unwrap_or("").to_string(),
        avatar_url: avatar,
    })
}

#[wasm_bindgen]
pub async fn fetch_messages(token: String, channel_id: String, limit: u32) -> Result<String, JsValue> {
    let resp = Request::get(&format!(
        "{}/channels/{}/messages?limit={}",
        API, channel_id, limit
    ))
    .header("Authorization", &auth_header(&token))
    .send()
    .await
    .map_err(|e| JsValue::from_str(&e.to_string()))?;

    if !resp.ok() {
        return Err(JsValue::from_str(&format!("HTTP {}", resp.status())));
    }

    let raw: Vec<Value> = resp.json().await.map_err(|e| JsValue::from_str(&e.to_string()))?;
    let mut msgs: Vec<MessageOut> = raw.iter().filter_map(parse_message).collect();
    msgs.reverse();

    Ok(serde_json::to_string(&msgs).unwrap())
}

#[wasm_bindgen]
pub async fn send_message(token: String, channel_id: String, content: String) -> Result<String, JsValue> {
    let resp = Request::post(&format!("{}/channels/{}/messages", API, channel_id))
        .header("Authorization", &auth_header(&token))
        .header("Content-Type", "application/json")
        .body(json!({ "content": content }).to_string())
        .map_err(|e| JsValue::from_str(&e.to_string()))?
        .send()
        .await
        .map_err(|e| JsValue::from_str(&e.to_string()))?;

    if !resp.ok() {
        return Err(JsValue::from_str(&format!("HTTP {}", resp.status())));
    }

    let raw: Value = resp.json().await.map_err(|e| JsValue::from_str(&e.to_string()))?;
    let msg = parse_message(&raw).ok_or_else(|| JsValue::from_str("parse error"))?;
    Ok(serde_json::to_string(&msg).unwrap())
}

#[wasm_bindgen]
pub fn start_gateway(token: String, callback: js_sys::Function) -> Result<(), JsValue> {
    let ws = WebSocket::new(GATEWAY)?;
    let ws_send_identify = ws.clone();
    let ws_for_interval = ws.clone();
    let seq = Rc::new(Cell::new(0i32));
    let interval_holder: Rc<RefCell<Option<Interval>>> = Rc::new(RefCell::new(None));
    let interval_holder_c = interval_holder.clone();
    let token_c = token.clone();
    let seq_c = seq.clone();

    let onmessage = Closure::<dyn FnMut(MessageEvent)>::new(move |e: MessageEvent| {
        if let Some(txt) = e.data().as_string() {
            let v: Value = serde_json::from_str(&txt).unwrap_or_default();
            if let Some(s) = v["s"].as_i64() {
                seq.set(s as i32);
            }
            let op = v["op"].as_i64().unwrap_or(-1);
            if op == 10 {
                let hb_ms = v["d"]["heartbeat_interval"].as_u64().unwrap_or(41250) as u32;
                let identify = json!({
                    "op": 2,
                    "d": {
                        "token": token_c,
                        "properties": {
                            "os": "iOS",
                            "browser": "Safari",
                            "device": "iPhone"
                        },
                        "compress": false,
                        "intents": (1 << 0) | (1 << 9) | (1 << 12) | (1 << 15)
                    }
                });
                let _ = ws_send_identify.send_with_str(&identify.to_string());

                let ws_hb = ws_for_interval.clone();
                let seq_hb = seq_c.clone();
                let interval = Interval::new(hb_ms, move || {
                    let payload = json!({ "op": 1, "d": seq_hb.get() });
                    let _ = ws_hb.send_with_str(&payload.to_string());
                });
                *interval_holder_c.borrow_mut() = Some(interval);
            } else if op == 0 && v["t"].as_str() == Some("MESSAGE_CREATE") {
                if let Some(msg) = parse_message(&v["d"]) {
                    let payload = json!({ "type": "message", "data": msg }).to_string();
                    let _ = callback.call1(&JsValue::NULL, &JsValue::from_str(&payload));
                }
            }
        }
    });

    ws.set_onmessage(Some(onmessage.as_ref().unchecked_ref()));
    onmessage.forget();

    Ok(())
}
