use serde_json::{json, Value};
use std::ffi::{CStr, CString};
use std::os::raw::c_char;

fn cstr<'a>(p: *const c_char) -> Option<&'a str> {
    if p.is_null() { return None; }
    unsafe { CStr::from_ptr(p) }.to_str().ok()
}

fn ret(s: String) -> *mut c_char {
    CString::new(s)
        .unwrap_or_else(|_| CString::new(r#"{"error":"nul byte"}"#).unwrap())
        .into_raw()
}

fn err_json(e: impl std::fmt::Display) -> *mut c_char {
    ret(json!({"error": e.to_string()}).to_string())
}

#[no_mangle]
pub extern "C" fn discord_free_string(s: *mut c_char) {
    if !s.is_null() {
        unsafe { drop(CString::from_raw(s)); }
    }
}

fn auth(token: &str) -> String {
    format!("Bot {}", token)
}

fn msg_json(v: &Value) -> Option<Value> {
    let id = v["id"].as_str()?;
    let channel_id = v["channel_id"].as_str()?;
    let a = &v["author"];
    let author_name = a["username"].as_str()?;
    let author_id = a["id"].as_str().unwrap_or("");
    let avatar_url = a["avatar"].as_str().map(|h| {
        format!("https://cdn.discordapp.com/avatars/{}/{}.png?size=64", author_id, h)
    });
    let content = v["content"].as_str().unwrap_or("");
    let timestamp = v["timestamp"].as_str().unwrap_or("");
    Some(json!({
        "id": id,
        "channel_id": channel_id,
        "author_name": author_name,
        "content": content,
        "timestamp": timestamp,
        "avatar_url": avatar_url
    }))
}

#[no_mangle]
pub extern "C" fn discord_fetch_guilds(token: *const c_char) -> *mut c_char {
    let token = match cstr(token) { Some(t) => t, None => return err_json("bad token") };
    let resp = ureq::get("https://discord.com/api/v10/users/@me/guilds")
        .set("Authorization", &auth(token))
        .call();
    let val: Value = match resp {
        Ok(r) => match r.into_json::<Value>() { Ok(v) => v, Err(e) => return err_json(e) },
        Err(ureq::Error::Status(c, _)) => return err_json(format!("HTTP {}", c)),
        Err(e) => return err_json(e),
    };
    let arr = val.as_array().cloned().unwrap_or_default();
    let out: Vec<Value> = arr.iter().filter_map(|g| {
        let id = g["id"].as_str()?;
        let name = g["name"].as_str()?;
        let icon_url = g["icon"].as_str().map(|h| {
            format!("https://cdn.discordapp.com/icons/{}/{}.png?size=128", id, h)
        });
        Some(json!({"id": id, "name": name, "icon_url": icon_url}))
    }).collect();
    ret(Value::Array(out).to_string())
}

#[no_mangle]
pub extern "C" fn discord_fetch_channels(token: *const c_char, guild_id: *const c_char) -> *mut c_char {
    let token = match cstr(token) { Some(t) => t, None => return err_json("bad token") };
    let guild_id = match cstr(guild_id) { Some(g) => g, None => return err_json("bad guild") };
    let url = format!("https://discord.com/api/v10/guilds/{}/channels", guild_id);
    let resp = ureq::get(&url).set("Authorization", &auth(token)).call();
    let val: Value = match resp {
        Ok(r) => match r.into_json::<Value>() { Ok(v) => v, Err(e) => return err_json(e) },
        Err(ureq::Error::Status(c, _)) => return err_json(format!("HTTP {}", c)),
        Err(e) => return err_json(e),
    };
    let arr = val.as_array().cloned().unwrap_or_default();
    let mut out: Vec<Value> = arr.iter().filter_map(|c| {
        let kind = c["type"].as_i64()?;
        if kind != 0 { return None; }
        Some(json!({
            "id": c["id"].as_str()?,
            "name": c["name"].as_str()?,
            "kind": kind,
            "position": c["position"].as_i64().unwrap_or(0)
        }))
    }).collect();
    out.sort_by_key(|c| c["position"].as_i64().unwrap_or(0));
    ret(Value::Array(out).to_string())
}

#[no_mangle]
pub extern "C" fn discord_fetch_messages(token: *const c_char, channel_id: *const c_char, limit: i32) -> *mut c_char {
    let token = match cstr(token) { Some(t) => t, None => return err_json("bad token") };
    let channel_id = match cstr(channel_id) { Some(c) => c, None => return err_json("bad channel") };
    let lim = if limit <= 0 { 50 } else { limit.min(100) };
    let url = format!("https://discord.com/api/v10/channels/{}/messages?limit={}", channel_id, lim);
    let resp = ureq::get(&url).set("Authorization", &auth(token)).call();
    let val: Value = match resp {
        Ok(r) => match r.into_json::<Value>() { Ok(v) => v, Err(e) => return err_json(e) },
        Err(ureq::Error::Status(c, _)) => return err_json(format!("HTTP {}", c)),
        Err(e) => return err_json(e),
    };
    let arr = val.as_array().cloned().unwrap_or_default();
    let mut out: Vec<Value> = arr.iter().filter_map(msg_json).collect();
    out.reverse();
    ret(Value::Array(out).to_string())
}

#[no_mangle]
pub extern "C" fn discord_send_message(token: *const c_char, channel_id: *const c_char, content: *const c_char) -> *mut c_char {
    let token = match cstr(token) { Some(t) => t, None => return err_json("bad token") };
    let channel_id = match cstr(channel_id) { Some(c) => c, None => return err_json("bad channel") };
    let content = match cstr(content) { Some(c) => c, None => return err_json("bad content") };
    let url = format!("https://discord.com/api/v10/channels/{}/messages", channel_id);
    let payload = json!({"content": content}).to_string();
    let resp = ureq::post(&url)
        .set("Authorization", &auth(token))
        .set("Content-Type", "application/json")
        .send_string(&payload);
    let val: Value = match resp {
        Ok(r) => match r.into_json::<Value>() { Ok(v) => v, Err(e) => return err_json(e) },
        Err(ureq::Error::Status(c, _)) => return err_json(format!("HTTP {}", c)),
        Err(e) => return err_json(e),
    };
    match msg_json(&val) {
        Some(m) => ret(m.to_string()),
        None => err_json("parse message failed"),
    }
}
