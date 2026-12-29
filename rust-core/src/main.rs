use eframe::egui;
use serde_json::{json, Value};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

const API: &str = "https://discord.com/api/v10";
const GATEWAY: &str = "wss://gateway.discord.gg/?v=10&encoding=json";

#[derive(Default, Clone)]
struct AppState {
    token: String,
    username: String,
    status: String,
    guilds: Vec<(String, String)>,          // (id, name)
    selected_guild: Option<String>,
    channels: Vec<(String, String)>,        // (id, name)
    selected_channel: Option<String>,
    messages: Vec<Msg>,
    input: String,
    event_rx: Option<mpsc::UnboundedReceiver<Event>>,
    send_tx: Option<mpsc::UnboundedSender<String>>,
}

#[derive(Clone)]
struct Msg {
    author: String,
    content: String,
}

#[derive(Clone)]
enum Event {
    Ready(String),
    Message { channel: String, author: String, content: String },
    Error(String),
}

struct App {
    state: Arc<Mutex<AppState>>,
    rt: tokio::runtime::Runtime,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let rt = tokio::runtime::Builder::new_multi_thread().enable_all().build().unwrap();
        Self {
            state: Arc::new(Mutex::new(AppState {
                status: "Chưa đăng nhập".into(),
                ..Default::default()
            })),
            rt,
        }
    }

    fn login(&self) {
        let state = self.state.clone();
        let token = state.lock().unwrap().token.clone();
        if token.is_empty() { return; }

        let (ev_tx, ev_rx) = mpsc::unbounded_channel();
        state.lock().unwrap().event_rx = Some(ev_rx);

        self.rt.spawn(async move {
            // Fetch guilds
            let client = reqwest::Client::new();
            let auth = format!("Bot {}", token);

            match client.get(format!("{}/users/@me/guilds", API))
                .header("Authorization", &auth)
                .send().await
            {
                Ok(r) if r.status().is_success() => {
                    let raw: Vec<Value> = r.json().await.unwrap_or_default();
                    let guilds: Vec<(String, String)> = raw.iter().filter_map(|g| {
                        Some((g["id"].as_str()?.to_string(), g["name"].as_str()?.to_string()))
                    }).collect();
                    state.lock().unwrap().guilds = guilds;
                }
                Ok(r) => {
                    let _ = ev_tx.send(Event::Error(format!("Auth lỗi: {}", r.status())));
                    return;
                }
                Err(e) => {
                    let _ = ev_tx.send(Event::Error(format!("Network: {}", e)));
                    return;
                }
            }

            // Gateway
            let (ws, _) = match tokio_tungstenite::connect_async(GATEWAY).await {
                Ok(w) => w,
                Err(e) => {
                    let _ = ev_tx.send(Event::Error(format!("WS: {}", e)));
                    return;
                }
            };
            use futures_util::{SinkExt, StreamExt};
            let (mut write, mut read) = ws.split();

            // Hello
            let hb_ms = loop {
                if let Some(Ok(tokio_tungstenite::tungstenite::Message::Text(t))) = read.next().await {
                    let v: Value = serde_json::from_str(&t).unwrap_or_default();
                    if v["op"] == 10 { break v["d"]["heartbeat_interval"].as_u64().unwrap_or(41250); }
                }
            };

            let identify = json!({
                "op": 2,
                "d": {
                    "token": token,
                    "properties": {"os": "windows", "browser": "discord-lite", "device": "discord-lite"},
                    "intents": (1 << 0) | (1 << 9) | (1 << 12) | (1 << 15)
                }
            });
            if write.send(tokio_tungstenite::tungstenite::Message::Text(identify.to_string())).await.is_err() {
                return;
            }

            // Send channel for outgoing messages
            let (send_tx, mut send_rx) = mpsc::unbounded_channel::<String>();
            state.lock().unwrap().send_tx = Some(send_tx);
            let write = std::sync::Arc::new(tokio::sync::Mutex::new(write));
            let write_clone = write.clone();
            tokio::spawn(async move {
                while let Some(txt) = send_rx.recv().await {
                    let mut w = write_clone.lock().await;
                    if w.send(tokio_tungstenite::tungstenite::Message::Text(txt)).await.is_err() { break; }
                }
            });

            // Heartbeat
            let seq = std::sync::Arc::new(tokio::sync::Mutex::new(None::<u64>));
            let seq_c = seq.clone();
            let write_c = write.clone();
            tokio::spawn(async move {
                let mut i = tokio::time::interval(std::time::Duration::from_millis(hb_ms));
                i.tick().await;
                loop {
                    i.tick().await;
                    let s = *seq_c.lock().await;
                    let mut w = write_c.lock().await;
                    let _ = w.send(tokio_tungstenite::tungstenite::Message::Text(
                        json!({"op":1,"d":s}).to_string()
                    )).await;
                }
            });

            // Read events
            while let Some(Ok(msg)) = read.next().await {
                let tokio_tungstenite::tungstenite::Message::Text(txt) = msg else { continue };
                let v: Value = serde_json::from_str(&txt).unwrap_or_default();
                if let Some(s) = v["s"].as_u64() { *seq.lock().await = Some(s); }

                if v["op"] == 0 {
                    match v["t"].as_str().unwrap_or("") {
                        "READY" => {
                            let u = v["d"]["user"]["username"].as_str().unwrap_or("?").to_string();
                            let _ = ev_tx.send(Event::Ready(u));
                        }
                        "MESSAGE_CREATE" => {
                            let cid = v["d"]["channel_id"].as_str().unwrap_or("").to_string();
                            let author = v["d"]["author"]["username"].as_str().unwrap_or("?").to_string();
                            let content = v["d"]["content"].as_str().unwrap_or("").to_string();
                            let _ = ev_tx.send(Event::Message { channel: cid, author, content });
                        }
                        _ => {}
                    }
                }
            }
        });
    }

    fn load_channels(&self, guild_id: String) {
        let state = self.state.clone();
        let token = state.lock().unwrap().token.clone();
        self.rt.spawn(async move {
            let client = reqwest::Client::new();
            let r = client.get(format!("{}/guilds/{}/channels", API, guild_id))
                .header("Authorization", format!("Bot {}", token))
                .send().await;
            if let Ok(r) = r {
                if let Ok(raw) = r.json::<Vec<Value>>().await {
                    let chans: Vec<(String, String)> = raw.iter().filter_map(|c| {
                        let kind = c["type"].as_i64()?;
                        if kind != 0 { return None; }  // chỉ text
                        Some((c["id"].as_str()?.to_string(), c["name"].as_str()?.to_string()))
                    }).collect();
                    state.lock().unwrap().channels = chans;
                }
            }
        });
    }

    fn load_messages(&self, channel_id: String) {
        let state = self.state.clone();
        let token = state.lock().unwrap().token.clone();
        self.rt.spawn(async move {
            let client = reqwest::Client::new();
            let r = client.get(format!("{}/channels/{}/messages?limit=50", API, channel_id))
                .header("Authorization", format!("Bot {}", token))
                .send().await;
            if let Ok(r) = r {
                if let Ok(raw) = r.json::<Vec<Value>>().await {
                    let mut msgs: Vec<Msg> = raw.iter().map(|m| Msg {
                        author: m["author"]["username"].as_str().unwrap_or("?").to_string(),
                        content: m["content"].as_str().unwrap_or("").to_string(),
                    }).collect();
                    msgs.reverse();
                    state.lock().unwrap().messages = msgs;
                }
            }
        });
    }

    fn send_message(&self, content: String) {
        let state = self.state.clone();
        let token = state.lock().unwrap().token.clone();
        let channel = match state.lock().unwrap().selected_channel.clone() {
            Some(c) => c,
            None => return,
        };
        self.rt.spawn(async move {
            let client = reqwest::Client::new();
            let _ = client.post(format!("{}/channels/{}/messages", API, channel))
                .header("Authorization", format!("Bot {}", token))
                .json(&json!({"content": content}))
                .send().await;
        });
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Drain event channel
        let mut st = self.state.lock().unwrap();
        let events: Vec<Event> = if let Some(rx) = st.event_rx.as_mut() {
            let mut v = Vec::new();
            while let Ok(e) = rx.try_recv() { v.push(e); }
            v
        } else { Vec::new() };

        for ev in events {
            match ev {
                Event::Ready(u) => {
                    st.username = u.clone();
                    st.status = format!("Online: {}", u);
                }
                Event::Error(e) => st.status = e,
                Event::Message { channel, author, content } => {
                    if st.selected_channel.as_deref() == Some(&channel) {
                        st.messages.push(Msg { author, content });
                    }
                }
            }
        }
        drop(st);

        // Layout
        egui::TopBottomPanel::top("top").show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label("Token:");
                let mut st = self.state.lock().unwrap();
                if st.username.is_empty() {
                    ui.text_edit_singleline(&mut st.token);
                    if ui.button("Login").clicked() {
                        drop(st);
                        self.login();
                    }
                } else {
                    ui.label(&st.status);
                }
            });
        });

        egui::SidePanel::left("servers").default_width(200.0).show(ctx, |ui| {
            ui.heading("Servers");
            let guilds = self.state.lock().unwrap().guilds.clone();
            for (id, name) in guilds {
                if ui.selectable_label(false, &name).clicked() {
                    self.state.lock().unwrap().selected_guild = Some(id.clone());
                    self.load_channels(id);
                }
            }
        });

        egui::SidePanel::left("channels").default_width(200.0).show(ctx, |ui| {
            ui.heading("Channels");
            let channels = self.state.lock().unwrap().channels.clone();
            for (id, name) in channels {
                let selected = self.state.lock().unwrap().selected_channel.as_deref() == Some(&id);
                if ui.selectable_label(selected, format!("# {}", name)).clicked() {
                    self.state.lock().unwrap().selected_channel = Some(id.clone());
                    self.load_messages(id);
                }
            }
        });

        egui::CentralPanel::default().show(ctx, |ui| {
            // Messages
            let msgs = self.state.lock().unwrap().messages.clone();
            egui::ScrollArea::vertical().stick_to_bottom(true).show(ui, |ui| {
                for m in &msgs {
                    ui.horizontal(|ui| {
                        ui.strong(&m.author);
                        ui.label(":");
                        ui.label(&m.content);
                    });
                }
            });

            // Input
            ui.separator();
            ui.horizontal(|ui| {
                let mut st = self.state.lock().unwrap();
                let resp = ui.text_edit_singleline(&mut st.input);
                let send = ui.button("Gửi").clicked()
                    || (resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                if send && !st.input.is_empty() {
                    let text = std::mem::take(&mut st.input);
                    drop(st);
                    self.send_message(text);
                }
            });
        });

        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions::default();
    eframe::run_native(
        "Discord Lite",
        options,
        Box::new(|cc| Ok(Box::new(App::new(cc)))),
    )
}