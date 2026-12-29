use bytemuck::{Pod, Zeroable};
use egui::{
    Align, Color32, CornerRadius, FontId, Frame, Layout, Margin, Pos2, Rect, RichText,
    ScrollArea, Stroke, TextureHandle, TextureOptions, Vec2, Visuals,
};
use egui_wgpu::wgpu;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void, CStr, CString};
use std::io::Read;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

// ---------- FFI tới Objective-C ----------
extern "C" {
    fn ios_present_text_input(req_id: i32, title: *const c_char, initial: *const c_char, is_password: i32);
    fn ios_read_clipboard(req_id: i32);
}

// ---------- Kiểu dữ liệu Discord ----------
#[derive(Clone, Deserialize)]
struct Guild {
    id: String,
    name: String,
    #[serde(default)]
    icon: Option<String>,
    #[serde(default)]
    unread: u32,
}

#[derive(Clone, Deserialize)]
struct Channel {
    id: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(rename = "type")]
    kind: u32,
    #[serde(default)]
    position: i32,
    #[serde(default)]
    parent_id: Option<String>,
}

#[derive(Clone, Deserialize, Serialize)]
struct Message {
    id: String,
    channel_id: String,
    content: String,
    timestamp: String,
    author: Author,
}

#[derive(Clone, Deserialize, Serialize)]
struct Author {
    id: String,
    username: String,
    #[serde(default)]
    avatar: Option<String>,
}

// ---------- Kênh giao tiếp UI <-> Mạng ----------
enum NetEvent {
    Guilds(Vec<Guild>),
    Channels(String, Vec<Channel>),
    Messages(String, Vec<Message>),
    NewMessage(Message),
    UpdateMessage(Message),
    DeleteMessage(String, String),
    GatewayReady(String),
    Error(String),
    ImageBytes(String, Vec<u8>),
}

// ---------- UI State ----------
struct UiApp {
    token: String,
    is_bot: bool,
    logged_in: bool,
    connecting: bool,
    status: String,
    guilds: Vec<Guild>,
    selected_guild: Option<String>,
    channels: Vec<Channel>,
    selected_channel: Option<String>,
    messages: Vec<Message>,
    draft: String,
    images: HashMap<String, TextureHandle>,
    loading_imgs: HashSet<String>,
    tx: Sender<NetEvent>,
    rx: Receiver<NetEvent>,
    net_tx: Sender<(String, bool)>,
}

impl UiApp {
    fn new() -> Self {
        let (tx, rx) = channel();
        let (net_tx, net_rx) = channel::<(String, bool)>();
        spawn_network(net_rx, tx.clone());
        Self {
            token: String::new(),
            is_bot: true,
            logged_in: false,
            connecting: false,
            status: "Sẵn sàng".into(),
            guilds: Vec::new(),
            selected_guild: None,
            channels: Vec::new(),
            selected_channel: None,
            messages: Vec::new(),
            draft: String::new(),
            images: HashMap::new(),
            loading_imgs: HashSet::new(),
            tx,
            rx,
            net_tx,
        }
    }

    fn avatar_url(a: &Author) -> String {
        match &a.avatar {
            Some(h) => format!("https://cdn.discordapp.com/avatars/{}/{}.png?size=64", a.id, h),
            None => format!("https://cdn.discordapp.com/embed/avatars/0.png"),
        }
    }

    fn guild_icon_url(g: &Guild) -> Option<String> {
        g.icon.as_ref().map(|h| format!("https://cdn.discordapp.com/icons/{}/{}.png?size=96", g.id, h))
    }

    fn ensure_image(&mut self, ctx: &egui::Context, url: &str) -> Option<TextureHandle> {
        if let Some(t) = self.images.get(url) {
            return Some(t.clone());
        }
        if !url.is_empty() && !self.loading_imgs.contains(url) {
            self.loading_imgs.insert(url.to_string());
            let tx = self.tx.clone();
            let u = url.to_string();
            std::thread::spawn(move || {
                if let Ok(resp) = ureq::get(&u).set("User-Agent", "DiscordLiteRust/1.0").call() {
                    let mut buf = Vec::new();
                    if resp.into_reader().read_to_end(&mut buf).is_ok() {
                        let _ = tx.send(NetEvent::ImageBytes(u, buf));
                    }
                }
            });
        }
        let _ = ctx;
        None
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                NetEvent::Guilds(g) => {
                    self.guilds = g;
                    if self.selected_guild.is_none() {
                        if let Some(first) = self.guilds.first() {
                            self.selected_guild = Some(first.id.clone());
                            self.load_channels(&first.id);
                        }
                    }
                    self.status = format!("Đã tải {} server", self.guilds.len());
                }
                NetEvent::Channels(gid, ch) => {
                    if self.selected_guild.as_deref() == Some(&gid) {
                        self.channels = ch;
                    }
                }
                NetEvent::Messages(cid, msgs) => {
                    if self.selected_channel.as_deref() == Some(&cid) {
                        self.messages = msgs;
                    }
                }
                NetEvent::NewMessage(m) => {
                    if self.selected_channel.as_deref() == Some(&m.channel_id) {
                        if !self.messages.iter().any(|x| x.id == m.id) {
                            self.messages.push(m);
                        }
                    }
                }
                NetEvent::UpdateMessage(m) => {
                    if self.selected_channel.as_deref() == Some(&m.channel_id) {
                        if let Some(pos) = self.messages.iter().position(|x| x.id == m.id) {
                            self.messages[pos] = m;
                        }
                    }
                }
                NetEvent::DeleteMessage(id, cid) => {
                    if self.selected_channel.as_deref() == Some(&cid) {
                        self.messages.retain(|x| x.id != id);
                    }
                }
                NetEvent::GatewayReady(u) => {
                    self.connecting = false;
                    self.status = format!("Online: {}", u);
                }
                NetEvent::Error(e) => {
                    self.connecting = false;
                    self.status = format!("Lỗi: {}", e);
                }
                NetEvent::ImageBytes(url, bytes) => {
                    self.loading_imgs.remove(&url);
                    if let Ok(img) = image::load_from_memory(&bytes) {
                        let rgba = img.to_rgba8();
                        let size = [rgba.width() as usize, rgba.height() as usize];
                        let color = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                        let handle = ctx.load_texture(url.clone(), color, TextureOptions::LINEAR);
                        self.images.insert(url, handle);
                    }
                }
            }
        }
    }

    fn load_channels(&self, gid: &str) {
        let token = self.token.clone();
        let is_bot = self.is_bot;
        let tx = self.tx.clone();
        let gid_s = gid.to_string();
        std::thread::spawn(move || {
            match api_get(&format!("/guilds/{}/channels", gid_s), &token, is_bot) {
                Ok(v) => {
                    let raw: Vec<Channel> = serde_json::from_value(v).unwrap_or_default();
                    let _ = tx.send(NetEvent::Channels(gid_s, raw));
                }
                Err(e) => {
                    let _ = tx.send(NetEvent::Error(e));
                }
            }
        });
    }

    fn load_messages(&self, cid: &str) {
        let token = self.token.clone();
        let is_bot = self.is_bot;
        let tx = self.tx.clone();
        let cid_s = cid.to_string();
        std::thread::spawn(move || {
            match api_get(&format!("/channels/{}/messages?limit=50", cid_s), &token, is_bot) {
                Ok(v) => {
                    let mut raw: Vec<Message> = serde_json::from_value(v).unwrap_or_default();
                    raw.reverse();
                    let _ = tx.send(NetEvent::Messages(cid_s, raw));
                }
                Err(e) => {
                    let _ = tx.send(NetEvent::Error(e));
                }
            }
        });
    }

    fn send_message(&self, cid: &str, content: &str) {
        let token = self.token.clone();
        let is_bot = self.is_bot;
        let tx = self.tx.clone();
        let cid_s = cid.to_string();
        let text = content.to_string();
        std::thread::spawn(move || {
            match api_post(&format!("/channels/{}/messages", cid_s), &token, is_bot, json!({"content": text})) {
                Ok(v) => {
                    if let Ok(m) = serde_json::from_value::<Message>(v) {
                        let _ = tx.send(NetEvent::NewMessage(m));
                    }
                }
                Err(e) => {
                    let _ = tx.send(NetEvent::Error(e));
                }
            }
        });
    }

    fn render_login(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(Frame::none().fill(Color32::from_rgb(49, 51, 56)))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(80.0);
                    ui.label(RichText::new("Discord Lite").font(FontId::proportional(34.0)).strong().color(Color32::from_rgb(88, 101, 242)));
                    ui.label(RichText::new("100% Rust UI • egui + Metal").color(Color32::from_rgb(148, 155, 164)));
                    ui.add_space(24.0);

                    let token_preview = if self.token.is_empty() { "Bấm để nhập Token..." } else { "••••••••••••••••••••" };
                    if ui.add_sized([320.0, 44.0], egui::Button::new(token_preview).fill(Color32::from_rgb(30, 31, 34))).clicked() {
                        let title = CString::new("Nhập Discord Token").unwrap();
                        let init = CString::new(self.token.as_str()).unwrap_or_else(|_| CString::new("").unwrap());
                        unsafe { ios_present_text_input(101, title.as_ptr(), init.as_ptr(), 1); }
                    }

                    if ui.add_sized([320.0, 38.0], egui::Button::new("Dán token từ bộ nhớ tạm").fill(Color32::from_rgb(43, 45, 49))).clicked() {
                        unsafe { ios_read_clipboard(102); }
                    }

                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.is_bot, true, "Bot Token (an toàn)");
                        ui.selectable_value(&mut self.is_bot, false, "User Token (dễ ban)");
                    });

                    ui.add_space(12.0);
                    let login_btn = ui.add_sized([320.0, 46.0], egui::Button::new(RichText::new("Đăng nhập").strong()).fill(Color32::from_rgb(88, 101, 242)));
                    if login_btn.clicked() && !self.token.is_empty() && !self.connecting {
                        self.connecting = true;
                        self.status = "Đang kết nối...".into();
                        let _ = self.net_tx.send((self.token.clone(), self.is_bot));
                    }

                    ui.add_space(12.0);
                    ui.label(RichText::new(&self.status).color(Color32::from_rgb(242, 63, 67)));
                });
            });
    }

    fn render_main(&mut self, ctx: &egui::Context) {
        // Cột server bên trái (rail)
        egui::SidePanel::left("server_rail")
            .exact_width(68.0)
            .frame(Frame::none().fill(Color32::from_rgb(30, 31, 34)))
            .show(ctx, |ui| {
                ui.add_space(12.0);
                ScrollArea::vertical().show(ui, |ui| {
                    let guilds = self.guilds.clone();
                    for g in guilds {
                        ui.add_space(6.0);
                        let selected = self.selected_guild.as_deref() == Some(&g.id);
                        let size = if selected { 50.0 } else { 46.0 };
                        ui.vertical_centered(|ui| {
                            let icon_url = Self::guild_icon_url(&g);
                            let tex = icon_url.as_deref().and_then(|u| self.ensure_image(ctx, u));
                            let resp = if let Some(tex) = tex {
                                ui.add(egui::ImageButton::new(egui::load::SizedTexture::new(tex.id(), Vec2::splat(size))).frame(false))
                            } else {
                                let label = g.name.chars().next().unwrap_or('?').to_string();
                                ui.add_sized([size, size], egui::Button::new(RichText::new(label).size(18.0).strong()).fill(Color32::from_rgb(88, 101, 242)).corner_radius(CornerRadius::same(16)))
                            };
                            if resp.clicked() {
                                self.selected_guild = Some(g.id.clone());
                                self.selected_channel = None;
                                self.messages.clear();
                                self.load_channels(&g.id);
                            }
                        });
                    }
                });
            });

        // Cột kênh
        egui::SidePanel::left("channels")
            .exact_width(230.0)
            .frame(Frame::none().fill(Color32::from_rgb(43, 45, 49)))
            .show(ctx, |ui| {
                let guild_name = self.guilds.iter().find(|g| Some(&g.id) == self.selected_guild.as_ref()).map(|g| g.name.clone()).unwrap_or_else(|| "Discord".into());
                Frame::none().fill(Color32::from_rgb(43, 45, 49)).inner_margin(Margin::same(12)).show(ui, |ui| {
                    ui.label(RichText::new(guild_name).size(16.0).strong().color(Color32::WHITE));
                    ui.label(RichText::new("29 thành viên • Cộng đồng").size(11.0).color(Color32::from_rgb(148, 155, 164)));
                    ui.add_space(8.0);
                    Frame::none().fill(Color32::from_rgb(30, 31, 34)).corner_radius(CornerRadius::same(6)).inner_margin(Margin::symmetric(8, 6)).show(ui, |ui| {
                        ui.label(RichText::new("Tìm kiếm").color(Color32::from_rgb(148, 155, 164)).size(13.0));
                    });
                });
                ui.separator();

                ScrollArea::vertical().show(ui, |ui| {
                    ui.add_space(6.0);
                    ui.label(RichText::new("  KÊNH VĂN BẢN").size(11.0).strong().color(Color32::from_rgb(148, 155, 164)));
                    let chans = self.channels.clone();
                    for c in chans {
                        let is_text = c.kind == 0;
                        let name = c.name.unwrap_or_else(|| "unknown".into());
                        let prefix = if is_text { "#" } else { "•" };
                        let selected = self.selected_channel.as_deref() == Some(&c.id);
                        let text_color = if selected { Color32::WHITE } else { Color32::from_rgb(148, 155, 164) };
                        let bg = if selected { Color32::from_rgb(64, 66, 73) } else { Color32::TRANSPARENT };
                        let resp = Frame::none().fill(bg).corner_radius(CornerRadius::same(4)).inner_margin(Margin::symmetric(8, 6)).show(ui, |ui| {
                            ui.label(RichText::new(format!("{} {}", prefix, name)).color(text_color).size(14.0));
                        }).response;
                        if resp.interact(egui::Sense::click()).clicked() && is_text {
                            self.selected_channel = Some(c.id.clone());
                            self.load_messages(&c.id);
                        }
                    }
                });
            });

        // Khung chat chính
        egui::CentralPanel::default()
            .frame(Frame::none().fill(Color32::from_rgb(49, 51, 56)))
            .show(ctx, |ui| {
                // Top bar
                let title = self.channels.iter().find(|c| Some(&c.id) == self.selected_channel.as_ref()).and_then(|c| c.name.clone()).unwrap_or_else(|| "chọn kênh".into());
                Frame::none().fill(Color32::from_rgb(49, 51, 56)).inner_margin(Margin::symmetric(12, 10)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("# {}", title)).size(15.0).strong().color(Color32::WHITE));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(&self.status).size(11.0).color(Color32::from_rgb(148, 155, 164)));
                        });
                    });
                });
                ui.separator();

                // Danh sách tin nhắn
                let input_h = 54.0;
                let avail_h = (ui.available_height() - input_h).max(100.0);
                ScrollArea::vertical()
                    .max_height(avail_h)
                    .stick_to_bottom(true)
                    .show(ui, |ui| {
                        let msgs = self.messages.clone();
                        for m in msgs {
                            ui.add_space(6.0);
                            ui.horizontal_top(|ui| {
                                let av_url = Self::avatar_url(&m.author);
                                let tex = self.ensure_image(ctx, &av_url);
                                if let Some(tex) = tex {
                                    ui.add(egui::Image::new(egui::load::SizedTexture::new(tex.id(), Vec2::splat(34.0))).corner_radius(CornerRadius::same(17)));
                                } else {
                                    let l = m.author.username.chars().next().unwrap_or('?').to_string();
                                    let _ = ui.add_sized([34.0, 34.0], egui::Button::new(l).fill(Color32::from_rgb(88, 101, 242)).corner_radius(CornerRadius::same(17)));
                                }
                                ui.vertical(|ui| {
                                    ui.horizontal(|ui| {
                                        ui.label(RichText::new(&m.author.username).strong().size(13.0).color(Color32::WHITE));
                                        ui.label(RichText::new(&m.timestamp).size(10.0).color(Color32::from_rgb(148, 155, 164)));
                                    });
                                    ui.label(RichText::new(&m.content).size(14.0).color(Color32::from_rgb(219, 222, 225)));
                                });
                            });
                        }
                    });

                // Ô nhập tin nhắn dưới cùng
                Frame::none().fill(Color32::from_rgb(56, 58, 64)).corner_radius(CornerRadius::same(8)).inner_margin(Margin::symmetric(10, 8)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let preview = if self.draft.is_empty() { "Nhắn tin...".to_string() } else { self.draft.clone() };
                        let input_btn = ui.add_sized([ui.available_width() - 74.0, 32.0], egui::Button::new(RichText::new(preview).color(Color32::from_rgb(148, 155, 164))).fill(Color32::from_rgb(30, 31, 34)));
                        if input_btn.clicked() {
                            let title = CString::new("Nhập tin nhắn").unwrap();
                            let init = CString::new(self.draft.as_str()).unwrap_or_else(|_| CString::new("").unwrap());
                            unsafe { ios_present_text_input(200, title.as_ptr(), init.as_ptr(), 0); }
                        }
                        let send_btn = ui.add_sized([64.0, 32.0], egui::Button::new(RichText::new("Gửi").strong()).fill(Color32::from_rgb(88, 101, 242)));
                        if send_btn.clicked() && !self.draft.trim().is_empty() {
                            if let Some(cid) = self.selected_channel.clone() {
                                let text = self.draft.trim().to_string();
                                self.draft.clear();
                                self.send_message(&cid, &text);
                            }
                        }
                    });
                });
            });
    }
}

// ---------- Mạng: REST + retry 429 + Gateway ----------
fn auth_value(token: &str, is_bot: bool) -> String {
    if is_bot { format!("Bot {}", token) } else { token.to_string() }
}

fn api_get(path: &str, token: &str, is_bot: bool) -> Result<Value, String> {
    let url = format!("https://discord.com/api/v10{}", path);
    let auth = auth_value(token, is_bot);
    for attempt in 0..4 {
        let resp = ureq::get(&url)
            .set("Authorization", &auth)
            .set("User-Agent", "DiscordBot (https://github.com/phamgiahuy082009-prog/discord-lite, 1.0)")
            .call();
        match resp {
            Ok(r) => return r.into_json::<Value>().map_err(|e| e.to_string()),
            Err(ureq::Error::Status(429, r)) => {
                let wait = r.into_json::<Value>().ok()
                    .and_then(|v| v["retry_after"].as_f64())
                    .unwrap_or(1.5);
                std::thread::sleep(Duration::from_secs_f64(wait.min(10.0) + 0.3));
            }
            Err(ureq::Error::Status(code, _)) => {
                if code == 401 { return Err("Token không hợp lệ (401)".into()); }
                return Err(format!("HTTP {}", code));
            }
            Err(e) => {
                if attempt == 3 { return Err(e.to_string()); }
                std::thread::sleep(Duration::from_millis(800));
            }
        }
    }
    Err("Quá nhiều yêu cầu (429)".into())
}

fn api_post(path: &str, token: &str, is_bot: bool, body: Value) -> Result<Value, String> {
    let url = format!("https://discord.com/api/v10{}", path);
    let auth = auth_value(token, is_bot);
    for _ in 0..4 {
        let resp = ureq::post(&url)
            .set("Authorization", &auth)
            .set("User-Agent", "DiscordBot (https://github.com/phamgiahuy082009-prog/discord-lite, 1.0)")
            .set("Content-Type", "application/json")
            .send_string(&body.to_string());
        match resp {
            Ok(r) => return r.into_json::<Value>().map_err(|e| e.to_string()),
            Err(ureq::Error::Status(429, r)) => {
                let wait = r.into_json::<Value>().ok()
                    .and_then(|v| v["retry_after"].as_f64())
                    .unwrap_or(1.5);
                std::thread::sleep(Duration::from_secs_f64(wait.min(10.0) + 0.3));
            }
            Err(ureq::Error::Status(code, _)) => return Err(format!("HTTP {}", code)),
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("Rate limit (429)".into())
}

fn spawn_network(rx_cmd: Receiver<(String, bool)>, tx_ev: Sender<NetEvent>) {
    std::thread::spawn(move || {
        while let Ok((token, is_bot)) = rx_cmd.recv() {
            let tx = tx_ev.clone();
            let tok = token.clone();
            // Lấy guilds
            std::thread::spawn(move || {
                match api_get("/users/@me/guilds", &tok, is_bot) {
                    Ok(v) => {
                        let g: Vec<Guild> = serde_json::from_value(v).unwrap_or_default();
                        let _ = tx.send(NetEvent::Guilds(g));
                    }
                    Err(e) => { let _ = tx.send(NetEvent::Error(e)); }
                }
            });
            // Gateway realtime
            let tx_gw = tx_ev.clone();
            let tok_gw = token.clone();
            std::thread::spawn(move || {
                gateway_thread(tok_gw, is_bot, tx_gw);
            });
        }
    });
}

fn gateway_thread(token: String, is_bot: bool, tx: Sender<NetEvent>) {
    use futures_util::{SinkExt, StreamExt};
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(r) => r,
        Err(_) => return,
    };
    rt.block_on(async move {
        loop {
            let ws = tokio_tungstenite::connect_async("wss://gateway.discord.gg/?v=10&encoding=json").await;
            let (ws, _) = match ws { Ok(w) => w, Err(_) => { tokio::time::sleep(Duration::from_secs(3)).await; continue; } };
            let (mut write, mut read) = ws.split();
            let mut hb_ms = 41250u64;
            let mut seq: Option<i64> = None;

            while let Some(msg) = read.next().await {
                let msg = match msg { Ok(m) => m, Err(_) => break };
                let tokio_tungstenite::tungstenite::Message::Text(txt) = msg else { continue };
                let v: Value = serde_json::from_str(&txt).unwrap_or_default();
                if let Some(s) = v["s"].as_i64() { seq = Some(s); }
                match v["op"].as_i64().unwrap_or(-1) {
                    10 => {
                        hb_ms = v["d"]["heartbeat_interval"].as_u64().unwrap_or(41250);
                        let identify = json!({
                            "op": 2,
                            "d": {
                                "token": token,
                                "properties": {"os": "iOS", "browser": "DiscordLiteRust", "device": "iPhone"},
                                "intents": (1 << 0) | (1 << 9) | (1 << 12) | (1 << 15)
                            }
                        });
                        let _ = write.send(tokio_tungstenite::tungstenite::Message::Text(identify.to_string())).await;
                    }
                    0 => {
                        match v["t"].as_str().unwrap_or("") {
                            "READY" => {
                                let u = v["d"]["user"]["username"].as_str().unwrap_or("?").to_string();
                                let _ = tx.send(NetEvent::GatewayReady(u));
                            }
                            "MESSAGE_CREATE" => {
                                if let Ok(m) = serde_json::from_value::<Message>(v["d"].clone()) {
                                    let _ = tx.send(NetEvent::NewMessage(m));
                                }
                            }
                            "MESSAGE_UPDATE" => {
                                if let Ok(m) = serde_json::from_value::<Message>(v["d"].clone()) {
                                    let _ = tx.send(NetEvent::UpdateMessage(m));
                                }
                            }
                            "MESSAGE_DELETE" => {
                                let id = v["d"]["id"].as_str().unwrap_or("").to_string();
                                let cid = v["d"]["channel_id"].as_str().unwrap_or("").to_string();
                                let _ = tx.send(NetEvent::DeleteMessage(id, cid));
                            }
                            _ => {}
                        }
                    }
                    7 => break,
                    _ => {}
                }
                let _ = hb_ms;
                let _ = seq;
            }
            let _ = is_bot;
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}

// ---------- FFI nhận kết quả từ bàn phím / clipboard iOS ----------
static PENDING_KEYBOARD: Mutex<Option<(i32, bool)>> = Mutex::new(None);
static KEYBOARD_RESULT: Mutex<Option<(i32, String)>> = Mutex::new(None);

#[no_mangle]
pub extern "C" fn rust_ios_keyboard_result(req_id: i32, text: *const c_char) {
    let s = if text.is_null() { String::new() } else { unsafe { CStr::from_ptr(text) }.to_string_lossy().to_string() };
    if let Ok(mut g) = KEYBOARD_RESULT.lock() {
        *g = Some((req_id, s));
    }
}

// ---------- Engine wgpu + egui ----------
struct WgpuEngine {
    surface: wgpu::Surface<'static>,
    device: wgpu::Device,
    queue: wgpu::Queue,
    config: wgpu::SurfaceConfiguration,
    renderer: egui_wgpu::Renderer,
    ctx: egui::Context,
    app: UiApp,
    width_pts: f32,
    height_pts: f32,
    scale: f32,
}

static ENGINE: OnceLock<Mutex<Option<WgpuEngine>>> = OnceLock::new();

fn engine_lock() -> &'static Mutex<Option<WgpuEngine>> {
    ENGINE.get_or_init(|| Mutex::new(None))
}

#[no_mangle]
pub extern "C" fn rust_ios_start(layer_ptr: *mut c_void, width: f32, height: f32, scale: f32) {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::METAL,
        ..Default::default()
    });
    let surface = unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::CoreAnimationLayer(layer_ptr))
    }.expect("create_surface");

    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: Some(&surface),
        force_fallback_adapter: false,
    })).expect("adapter");

    let (device, queue) = pollster::block_on(adapter.request_device(
        &wgpu::DeviceDescriptor {
            label: Some("DiscordRustDevice"),
            required_features: wgpu::Features::empty(),
            required_limits: wgpu::Limits::downlevel_defaults(),
            memory_hints: wgpu::MemoryHints::Performance,
        },
        None,
    )).expect("device");

    let caps = surface.get_capabilities(&adapter);
    let format = caps.formats.iter().copied().find(|f| !f.is_srgb()).unwrap_or(caps.formats[0]);
    let w_px = (width * scale) as u32;
    let h_px = (height * scale) as u32;

    let config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        width: w_px.max(1),
        height: h_px.max(1),
        present_mode: wgpu::PresentMode::Fifo,
        alpha_mode: wgpu::CompositeAlphaMode::Opaque,
        view_formats: vec![],
        desired_maximum_frame_latency: 2,
    };
    surface.configure(&device, &config);

    let renderer = egui_wgpu::Renderer::new(&device, format, None, 1, false);
    let ctx = egui::Context::default();
    ctx.set_visuals(Visuals::dark());
    ctx.set_pixels_per_point(scale);

    let mut eng = WgpuEngine {
        surface,
        device,
        queue,
        config,
        renderer,
        ctx,
        app: UiApp::new(),
        width_pts: width,
        height_pts: height,
        scale,
    };

    // Áp kết quả bàn phím / clipboard vào app
    eng.app.token.clear();
    *engine_lock().lock().unwrap() = Some(eng);
}

#[no_mangle]
pub extern "C" fn rust_ios_resize(width: f32, height: f32, scale: f32) {
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(eng) = guard.as_mut() {
            eng.width_pts = width;
            eng.height_pts = height;
            eng.scale = scale;
            eng.config.width = ((width * scale) as u32).max(1);
            eng.config.height = ((height * scale) as u32).max(1);
            eng.surface.configure(&eng.device, &eng.config);
            eng.ctx.set_pixels_per_point(scale);
        }
    }
}

static TOUCH_EVENTS: OnceLock<Mutex<Vec<(i32, f32, f32)>>> = OnceLock::new();

fn touch_queue() -> &'static Mutex<Vec<(i32, f32, f32)>> {
    TOUCH_EVENTS.get_or_init(|| Mutex::new(Vec::new()))
}

#[no_mangle]
pub extern "C" fn rust_ios_touch(phase: i32, x: f32, y: f32) {
    if let Ok(mut q) = touch_queue().lock() {
        q.push((phase, x, y));
    }
}

#[no_mangle]
pub extern "C" fn rust_ios_frame() {
    // 1. Nhận kết quả keyboard / clipboard
    let kb_res = KEYBOARD_RESULT.lock().ok().and_then(|mut g| g.take());
    let touches: Vec<(i32, f32, f32)> = touch_queue().lock().ok().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();

    let mut guard = match engine_lock().lock() {
        Ok(g) => g,
        Err(_) => return,
    };
    let eng = match guard.as_mut() {
        Some(e) => e,
        None => return,
    };

    // Xử lý keyboard/clipboard
    if let Some((req_id, text)) = kb_res {
        if req_id == 101 {
            eng.app.token = text;
        } else if req_id == 102 || req_id == 103 {
            eng.app.token = text;
        } else if req_id == 200 {
            if !text.trim().is_empty() {
                if let Some(cid) = eng.app.selected_channel.clone() {
                    eng.app.send_message(&cid, text.trim());
                }
            }
        }
    }

    eng.app.poll_events(&eng.ctx);

    // 2. RawInput + touches
    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(eng.width_pts, eng.height_pts)));
    for (phase, x, y) in touches {
        raw.events.push(egui::Event::PointerMoved(Pos2::new(x, y)));
        if phase == 0 {
            raw.events.push(egui::Event::PointerButton {
                pos: Pos2::new(x, y),
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            });
        } else if phase == 2 {
            raw.events.push(egui::Event::PointerButton {
                pos: Pos2::new(x, y),
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::NONE,
            });
        }
    }

    // 3. Chạy egui
    let full_output = eng.ctx.run(raw, |ctx| {
        if !eng.app.logged_in {
            if eng.app.connecting {
                eng.app.render_login(ctx);
            } else {
                eng.app.render_login(ctx);
            }
        } else {
            eng.app.render_main(ctx);
        }
    });

    // Chuyển trạng thái đăng nhập nếu Gateway READY hoặc có guilds
    if !eng.app.logged_in && !eng.app.guilds.is_empty() {
        eng.app.logged_in = true;
        eng.app.connecting = false;
    }

    // 4. Tessellate + render wgpu
    let paint_jobs = eng.ctx.tessellate(full_output.shapes, full_output.pixels_per_point);
    let screen_desc = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [eng.config.width, eng.config.height],
        pixels_per_point: full_output.pixels_per_point,
    };

    for (id, delta) in &full_output.textures_delta.set {
        eng.renderer.update_texture(&eng.device, &eng.queue, *id, delta);
    }

    let frame = match eng.surface.get_current_texture() {
        Ok(f) => f,
        Err(_) => return,
    };
    let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = eng.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("egui_enc") });

    eng.renderer.update_buffers(&eng.device, &eng.queue, &mut encoder, &paint_jobs, &screen_desc);

    {
        let rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("egui_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.12, g: 0.125, b: 0.135, a: 1.0 }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None,
            timestamp_writes: None,
            occlusion_query_set: None,
        });
        let mut rpass = rpass.forget_lifetime();
        eng.renderer.render(&mut rpass, &paint_jobs, &screen_desc);
    }

    eng.queue.submit(Some(encoder.finish()));
    frame.present();

    for id in &full_output.textures_delta.free {
        eng.renderer.free_texture(id);
    }
    eng.ctx.request_repaint();
}
