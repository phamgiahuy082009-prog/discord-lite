#![allow(unused_imports, dead_code)]

use egui::{
    Align, Color32, FontId, Frame, Layout, Margin, Pos2, Rect, RichText, Rounding,
    ScrollArea, TextureHandle, TextureOptions, Vec2, Visuals,
};
use egui_wgpu::wgpu;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void, CStr, CString};
use std::io::Read;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

extern "C" {
    fn ios_present_text_input(req_id: i32, title: *const c_char, initial: *const c_char, is_password: i32);
    fn ios_read_clipboard(req_id: i32);
    fn ios_save_token(token: *const c_char);
    fn ios_load_token() -> *mut c_char;
    fn ios_clear_token();
    fn ios_free_cstr(ptr: *mut c_char);
}

static CURRENT_GEN: AtomicU64 = AtomicU64::new(0);
static ENGINE: OnceLock<Mutex<Option<WgpuEngine>>> = OnceLock::new();
fn engine_lock() -> &'static Mutex<Option<WgpuEngine>> {
    ENGINE.get_or_init(|| Mutex::new(None))
}

#[derive(Clone, Deserialize)]
struct Guild {
    id: String,
    name: String,
    #[serde(default)]
    icon: Option<String>,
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

#[derive(Clone, Copy, PartialEq)]
enum Screen {
    Login,
    Mfa,
    Main,
}

enum NetEvent {
    Guilds(Vec<Guild>),
    Channels(String, Vec<Channel>),
    Messages(String, Vec<Message>),
    NewMessage(Message),
    UpdateMessage(Message),
    DeleteMessage(String, String),
    LoginOk(String),
    MfaNeeded { ticket: String, instance_id: String },
    LoginErr(String),
    GatewayReady(String),
    Error(String),
    ImageBytes(String, Vec<u8>),
}

struct NetMsg {
    gen: u64,
    ev: NetEvent,
}

struct UiApp {
    screen: Screen,
    token: String,
    is_bot: bool,
    use_token_fallback: bool,
    login_input: String,
    password_input: String,
    mfa_code: String,
    mfa_ticket: String,
    mfa_instance: String,
    logging_in: bool,
    status: String,
    guilds: Vec<Guild>,
    selected_guild: Option<String>,
    channels: Vec<Channel>,
    selected_channel: Option<String>,
    messages: Vec<Message>,
    draft: String,
    images: HashMap<String, TextureHandle>,
    loading_imgs: HashSet<String>,
    tx: Sender<NetMsg>,
    rx: Receiver<NetMsg>,
    generation: u64,
}

impl UiApp {
    fn new() -> Self {
        let (tx, rx) = channel();
        let mut app = Self {
            screen: Screen::Login,
            token: String::new(),
            is_bot: false,
            use_token_fallback: false,
            login_input: String::new(),
            password_input: String::new(),
            mfa_code: String::new(),
            mfa_ticket: String::new(),
            mfa_instance: String::new(),
            logging_in: false,
            status: "Nhập Email và Mật khẩu để đăng nhập".into(),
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
            generation: CURRENT_GEN.load(Ordering::SeqCst),
        };

        let saved = unsafe {
            let ptr = ios_load_token();
            if ptr.is_null() {
                String::new()
            } else {
                let s = CStr::from_ptr(ptr).to_string_lossy().to_string();
                ios_free_cstr(ptr);
                s
            }
        };
        if !saved.is_empty() {
            app.token = saved;
            app.is_bot = false;
            app.start_session();
        }
        app
    }

    fn start_session(&mut self) {
        let gen = CURRENT_GEN.fetch_add(1, Ordering::SeqCst) + 1;
        self.generation = gen;
        self.screen = Screen::Main;
        self.logging_in = false;
        self.status = "Đang tải máy chủ...".into();

        let ctoken = CString::new(self.token.as_str()).unwrap_or_else(|_| CString::new("").unwrap());
        unsafe { ios_save_token(ctoken.as_ptr()); }

        let token = self.token.clone();
        let is_bot = self.is_bot;
        let tx = self.tx.clone();

        std::thread::spawn(move || {
            match api_get("/users/@me/guilds", &token, is_bot) {
                Ok(v) => {
                    let g: Vec<Guild> = serde_json::from_value(v).unwrap_or_default();
                    let _ = tx.send(NetMsg { gen, ev: NetEvent::Guilds(g) });
                }
                Err(e) => {
                    let _ = tx.send(NetMsg { gen, ev: NetEvent::Error(e) });
                }
            }
        });

        let tx_gw = self.tx.clone();
        let tok_gw = self.token.clone();
        std::thread::spawn(move || {
            gateway_thread(tok_gw, is_bot, tx_gw, gen);
        });
    }

    fn logout(&mut self) {
        unsafe { ios_clear_token(); }
        let gen = CURRENT_GEN.fetch_add(1, Ordering::SeqCst) + 1;
        self.generation = gen;
        self.screen = Screen::Login;
        self.token.clear();
        self.login_input.clear();
        self.password_input.clear();
        self.mfa_code.clear();
        self.guilds.clear();
        self.channels.clear();
        self.messages.clear();
        self.selected_guild = None;
        self.selected_channel = None;
        self.logging_in = false;
        self.status = "Đã đăng xuất".into();
    }

    fn do_login(&mut self) {
        let login = self.login_input.trim().to_string();
        let pass = self.password_input.clone();
        if login.is_empty() || pass.is_empty() { return; }
        self.logging_in = true;
        self.status = "Đang kiểm tra tài khoản...".into();

        let tx = self.tx.clone();
        let gen = self.generation;
        std::thread::spawn(move || {
            match api_login(&login, &pass) {
                Ok(LoginOutcome::Token(t)) => {
                    let _ = tx.send(NetMsg { gen, ev: NetEvent::LoginOk(t) });
                }
                Ok(LoginOutcome::Mfa { ticket, instance_id }) => {
                    let _ = tx.send(NetMsg { gen, ev: NetEvent::MfaNeeded { ticket, instance_id } });
                }
                Err(e) => {
                    let _ = tx.send(NetMsg { gen, ev: NetEvent::LoginErr(e) });
                }
            }
        });
    }

    fn do_mfa(&mut self) {
        let code = self.mfa_code.trim().to_string();
        if code.is_empty() { return; }
        self.logging_in = true;
        self.status = "Đang xác thực 2FA...".into();
        let ticket = self.mfa_ticket.clone();
        let instance_id = self.mfa_instance.clone();
        let tx = self.tx.clone();
        let gen = self.generation;
        std::thread::spawn(move || {
            match api_mfa_totp(&ticket, &instance_id, &code) {
                Ok(t) => { let _ = tx.send(NetMsg { gen, ev: NetEvent::LoginOk(t) }); }
                Err(e) => { let _ = tx.send(NetMsg { gen, ev: NetEvent::LoginErr(e) }); }
            }
        });
    }

    fn load_channels(&self, gid: &str) {
        let token = self.token.clone();
        let is_bot = self.is_bot;
        let tx = self.tx.clone();
        let gen = self.generation;
        let gid_s = gid.to_string();
        std::thread::spawn(move || {
            match api_get(&format!("/guilds/{}/channels", gid_s), &token, is_bot) {
                Ok(v) => {
                    let raw: Vec<Channel> = serde_json::from_value(v).unwrap_or_default();
                    let _ = tx.send(NetMsg { gen, ev: NetEvent::Channels(gid_s, raw) });
                }
                Err(e) => { let _ = tx.send(NetMsg { gen, ev: NetEvent::Error(e) }); }
            }
        });
    }

    fn load_messages(&self, cid: &str) {
        let token = self.token.clone();
        let is_bot = self.is_bot;
        let tx = self.tx.clone();
        let gen = self.generation;
        let cid_s = cid.to_string();
        std::thread::spawn(move || {
            match api_get(&format!("/channels/{}/messages?limit=50", cid_s), &token, is_bot) {
                Ok(v) => {
                    let mut raw: Vec<Message> = serde_json::from_value(v).unwrap_or_default();
                    raw.reverse();
                    let _ = tx.send(NetMsg { gen, ev: NetEvent::Messages(cid_s, raw) });
                }
                Err(e) => { let _ = tx.send(NetMsg { gen, ev: NetEvent::Error(e) }); }
            }
        });
    }

    fn send_message(&self, cid: &str, content: &str) {
        let token = self.token.clone();
        let is_bot = self.is_bot;
        let tx = self.tx.clone();
        let gen = self.generation;
        let cid_s = cid.to_string();
        let text = content.to_string();
        std::thread::spawn(move || {
            match api_post(&format!("/channels/{}/messages", cid_s), &token, is_bot, json!({"content": text})) {
                Ok(v) => {
                    if let Ok(m) = serde_json::from_value::<Message>(v) {
                        let _ = tx.send(NetMsg { gen, ev: NetEvent::NewMessage(m) });
                    }
                }
                Err(e) => { let _ = tx.send(NetMsg { gen, ev: NetEvent::Error(e) }); }
            }
        });
    }

    fn avatar_url(a: &Author) -> String {
        match &a.avatar {
            Some(h) => format!("https://cdn.discordapp.com/avatars/{}/{}.png?size=64", a.id, h),
            None => "https://cdn.discordapp.com/embed/avatars/0.png".to_string(),
        }
    }

    fn guild_icon_url(g: &Guild) -> Option<String> {
        g.icon.as_ref().map(|h| format!("https://cdn.discordapp.com/icons/{}/{}.png?size=96", g.id, h))
    }

    fn ensure_image(&mut self, ctx: &egui::Context, url: &str) -> Option<TextureHandle> {
        if let Some(t) = self.images.get(url) { return Some(t.clone()); }
        if !url.is_empty() && !self.loading_imgs.contains(url) {
            self.loading_imgs.insert(url.to_string());
            let tx = self.tx.clone();
            let gen = self.generation;
            let u = url.to_string();
            std::thread::spawn(move || {
                if let Ok(resp) = ureq::get(&u).set("User-Agent", "Discord/250.0 CFNetwork/1496.0.7 Darwin/23.5.0").call() {
                    let mut buf = Vec::new();
                    if resp.into_reader().read_to_end(&mut buf).is_ok() {
                        let _ = tx.send(NetMsg { gen, ev: NetEvent::ImageBytes(u, buf) });
                    }
                }
            });
        }
        let _ = ctx;
        None
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        while let Ok(msg) = self.rx.try_recv() {
            if msg.gen != self.generation { continue; }
            match msg.ev {
                NetEvent::LoginOk(t) => {
                    self.token = t;
                    self.is_bot = false;
                    self.start_session();
                }
                NetEvent::MfaNeeded { ticket, instance_id } => {
                    self.logging_in = false;
                    self.mfa_code.clear();
                    self.mfa_ticket = ticket;
                    self.mfa_instance = instance_id;
                    self.screen = Screen::Mfa;
                    self.status = "Nhập mã 6 số từ ứng dụng xác thực".into();
                }
                NetEvent::LoginErr(e) => {
                    self.logging_in = false;
                    self.status = e;
                }
                NetEvent::Guilds(g) => {
                    self.guilds = g;
                    if self.selected_guild.is_none() {
                        if let Some(first) = self.guilds.first() {
                            self.selected_guild = Some(first.id.clone());
                            self.load_channels(&first.id);
                        }
                    }
                    self.status = format!("Đã tải {} máy chủ", self.guilds.len());
                }
                NetEvent::Channels(gid, ch) => {
                    if self.selected_guild.as_deref() == Some(&gid) { self.channels = ch; }
                }
                NetEvent::Messages(cid, msgs) => {
                    if self.selected_channel.as_deref() == Some(&cid) { self.messages = msgs; }
                }
                NetEvent::NewMessage(m) => {
                    if self.selected_channel.as_deref() == Some(&m.channel_id) {
                        if !self.messages.iter().any(|x| x.id == m.id) { self.messages.push(m); }
                    }
                }
                NetEvent::UpdateMessage(m) => {
                    if self.selected_channel.as_deref() == Some(&m.channel_id) {
                        if let Some(pos) = self.messages.iter().position(|x| x.id == m.id) { self.messages[pos] = m; }
                    }
                }
                NetEvent::DeleteMessage(id, cid) => {
                    if self.selected_channel.as_deref() == Some(&cid) { self.messages.retain(|x| x.id != id); }
                }
                NetEvent::GatewayReady(u) => {
                    self.status = format!("Online: {}", u);
                }
                NetEvent::Error(e) => {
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

    fn render_login(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(Frame::none().fill(Color32::from_rgb(49, 51, 56)))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(70.0);
                    ui.label(RichText::new("Discord Lite").font(FontId::proportional(34.0)).strong().color(Color32::from_rgb(88, 101, 242)));
                    ui.label(RichText::new("Đăng nhập bằng tài khoản Discord").color(Color32::from_rgb(148, 155, 164)));
                    ui.add_space(24.0);

                    if !self.use_token_fallback {
                        let email_preview = if self.login_input.is_empty() { "Email hoặc số điện thoại".to_string() } else { self.login_input.clone() };
                        if ui.add_sized([320.0, 44.0], egui::Button::new(email_preview).fill(Color32::from_rgb(30, 31, 34))).clicked() {
                            let title = CString::new("Email hoặc Số điện thoại").unwrap();
                            let init = CString::new(self.login_input.as_str()).unwrap_or_else(|_| CString::new("").unwrap());
                            unsafe { ios_present_text_input(301, title.as_ptr(), init.as_ptr(), 0); }
                        }
                        ui.add_space(8.0);
                        let pass_preview = if self.password_input.is_empty() { "Mật khẩu".to_string() } else { "••••••••••••••".to_string() };
                        if ui.add_sized([320.0, 44.0], egui::Button::new(pass_preview).fill(Color32::from_rgb(30, 31, 34))).clicked() {
                            let title = CString::new("Mật khẩu").unwrap();
                            let init = CString::new(self.password_input.as_str()).unwrap_or_else(|_| CString::new("").unwrap());
                            unsafe { ios_present_text_input(302, title.as_ptr(), init.as_ptr(), 1); }
                        }
                        ui.add_space(12.0);
                        let btn = ui.add_sized([320.0, 46.0], egui::Button::new(RichText::new(if self.logging_in { "Đang đăng nhập..." } else { "Đăng nhập" }).strong()).fill(Color32::from_rgb(88, 101, 242)));
                        if btn.clicked() && !self.logging_in && !self.login_input.is_empty() && !self.password_input.is_empty() {
                            self.do_login();
                        }
                        ui.add_space(12.0);
                        if ui.button("Hoặc dùng Token thay thế").clicked() {
                            self.use_token_fallback = true;
                        }
                    } else {
                        let tok_preview = if self.token.is_empty() { "Bấm để nhập Token...".to_string() } else { "••••••••••••••••••••".to_string() };
                        if ui.add_sized([320.0, 44.0], egui::Button::new(tok_preview).fill(Color32::from_rgb(30, 31, 34))).clicked() {
                            let title = CString::new("Nhập Discord Token").unwrap();
                            let init = CString::new(self.token.as_str()).unwrap_or_else(|_| CString::new("").unwrap());
                            unsafe { ios_present_text_input(101, title.as_ptr(), init.as_ptr(), 1); }
                        }
                        if ui.add_sized([320.0, 38.0], egui::Button::new("Dán token từ bộ nhớ tạm").fill(Color32::from_rgb(43, 45, 49))).clicked() {
                            unsafe { ios_read_clipboard(102); }
                        }
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.selectable_value(&mut self.is_bot, true, "Bot Token (an toàn)");
                            ui.selectable_value(&mut self.is_bot, false, "User Token (dễ ban)");
                        });
                        ui.add_space(8.0);
                        let btn = ui.add_sized([320.0, 44.0], egui::Button::new(RichText::new("Vào bằng Token").strong()).fill(Color32::from_rgb(88, 101, 242)));
                        if btn.clicked() && !self.token.is_empty() {
                            self.start_session();
                        }
                        ui.add_space(8.0);
                        if ui.button("Quay lại đăng nhập Email/Mật khẩu").clicked() {
                            self.use_token_fallback = false;
                        }
                    }

                    ui.add_space(12.0);
                    ui.label(RichText::new(&self.status).color(Color32::from_rgb(242, 63, 67)));
                });
            });
    }

    fn render_mfa(&mut self, ctx: &egui::Context) {
        egui::CentralPanel::default()
            .frame(Frame::none().fill(Color32::from_rgb(49, 51, 56)))
            .show(ctx, |ui| {
                ui.vertical_centered(|ui| {
                    ui.add_space(90.0);
                    ui.label(RichText::new("Xác thực 2 lớp (2FA)").font(FontId::proportional(26.0)).strong().color(Color32::WHITE));
                    ui.add_space(8.0);
                    ui.label(RichText::new("Nhập mã 6 số từ Google Authenticator / Authy").color(Color32::from_rgb(148, 155, 164)));
                    ui.add_space(20.0);
                    let preview = if self.mfa_code.is_empty() { "Mã 6 số".to_string() } else { self.mfa_code.clone() };
                    if ui.add_sized([280.0, 44.0], egui::Button::new(preview).fill(Color32::from_rgb(30, 31, 34))).clicked() {
                        let title = CString::new("Mã xác thực 2FA").unwrap();
                        let init = CString::new(self.mfa_code.as_str()).unwrap_or_else(|_| CString::new("").unwrap());
                        unsafe { ios_present_text_input(303, title.as_ptr(), init.as_ptr(), 0); }
                    }
                    ui.add_space(12.0);
                    let btn = ui.add_sized([280.0, 44.0], egui::Button::new(RichText::new("Xác nhận").strong()).fill(Color32::from_rgb(88, 101, 242)));
                    if btn.clicked() && !self.logging_in {
                        self.do_mfa();
                    }
                    ui.add_space(12.0);
                    ui.label(RichText::new(&self.status).color(Color32::from_rgb(242, 63, 67)));
                    ui.add_space(8.0);
                    if ui.button("Quay lại").clicked() {
                        self.screen = Screen::Login;
                    }
                });
            });
    }

    fn render_main(&mut self, ctx: &egui::Context) {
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
                                ui.add_sized([size, size], egui::Button::new(RichText::new(label).size(18.0).strong()).fill(Color32::from_rgb(88, 101, 242)).rounding(Rounding::same(16.0)))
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

        egui::SidePanel::left("channels")
            .exact_width(230.0)
            .frame(Frame::none().fill(Color32::from_rgb(43, 45, 49)))
            .show(ctx, |ui| {
                let guild_name = self.guilds.iter().find(|g| Some(&g.id) == self.selected_guild.as_ref()).map(|g| g.name.clone()).unwrap_or_else(|| "Discord".into());
                Frame::none().fill(Color32::from_rgb(43, 45, 49)).inner_margin(Margin::same(12.0)).show(ui, |ui| {
                    ui.label(RichText::new(guild_name).size(16.0).strong().color(Color32::WHITE));
                    ui.label(RichText::new("29 thành viên • Cộng đồng").size(11.0).color(Color32::from_rgb(148, 155, 164)));
                    ui.add_space(8.0);
                    if ui.add_sized([ui.available_width(), 30.0], egui::Button::new(RichText::new("Đăng xuất").size(12.0)).fill(Color32::from_rgb(30, 31, 34))).clicked() {
                        self.logout();
                        return;
                    }
                });
                ui.separator();

                ScrollArea::vertical().show(ui, |ui| {
                    ui.add_space(6.0);
                    ui.label(RichText::new("  KÊNH VĂN BẢN").size(11.0).strong().color(Color32::from_rgb(148, 155, 164)));
                    let chans = self.channels.clone();
                    for c in chans {
                        let is_text = c.kind == 0 || c.kind == 5;
                        let name = c.name.unwrap_or_else(|| "unknown".into());
                        let prefix = if is_text { "#" } else { "•" };
                        let selected = self.selected_channel.as_deref() == Some(&c.id);
                        let text_color = if selected { Color32::WHITE } else { Color32::from_rgb(148, 155, 164) };
                        let bg = if selected { Color32::from_rgb(64, 66, 73) } else { Color32::TRANSPARENT };
                        let resp = Frame::none().fill(bg).rounding(Rounding::same(4.0)).inner_margin(Margin::symmetric(8.0, 6.0)).show(ui, |ui| {
                            ui.label(RichText::new(format!("{} {}", prefix, name)).color(text_color).size(14.0));
                        }).response;
                        if resp.interact(egui::Sense::click()).clicked() && is_text {
                            self.selected_channel = Some(c.id.clone());
                            self.load_messages(&c.id);
                        }
                    }
                });
            });

        egui::CentralPanel::default()
            .frame(Frame::none().fill(Color32::from_rgb(49, 51, 56)))
            .show(ctx, |ui| {
                let title = self.channels.iter().find(|c| Some(&c.id) == self.selected_channel.as_ref()).and_then(|c| c.name.clone()).unwrap_or_else(|| "chọn kênh".into());
                Frame::none().fill(Color32::from_rgb(49, 51, 56)).inner_margin(Margin::symmetric(12.0, 10.0)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("# {}", title)).size(15.0).strong().color(Color32::WHITE));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.label(RichText::new(&self.status).size(11.0).color(Color32::from_rgb(148, 155, 164)));
                        });
                    });
                });
                ui.separator();

                let input_h = 54.0;
                let avail_h = (ui.available_height() - input_h).max(100.0);
                ScrollArea::vertical().max_height(avail_h).stick_to_bottom(true).show(ui, |ui| {
                    let msgs = self.messages.clone();
                    for m in msgs {
                        ui.add_space(6.0);
                        ui.horizontal_top(|ui| {
                            let av_url = Self::avatar_url(&m.author);
                            let tex = self.ensure_image(ctx, &av_url);
                            if let Some(tex) = tex {
                                ui.add(egui::Image::new(egui::load::SizedTexture::new(tex.id(), Vec2::splat(34.0))).rounding(Rounding::same(17.0)));
                            } else {
                                let l = m.author.username.chars().next().unwrap_or('?').to_string();
                                let _ = ui.add_sized([34.0, 34.0], egui::Button::new(l).fill(Color32::from_rgb(88, 101, 242)).rounding(Rounding::same(17.0)));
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

                Frame::none().fill(Color32::from_rgb(56, 58, 64)).rounding(Rounding::same(8.0)).inner_margin(Margin::symmetric(10.0, 8.0)).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        let preview = if self.draft.is_empty() { "Nhắn tin...".to_string() } else { self.draft.clone() };
                        let w = (ui.available_width() - 74.0).max(60.0);
                        let input_btn = ui.add_sized([w, 32.0], egui::Button::new(RichText::new(preview).color(Color32::from_rgb(148, 155, 164))).fill(Color32::from_rgb(30, 31, 34)));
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

enum LoginOutcome {
    Token(String),
    Mfa { ticket: String, instance_id: String },
}

fn auth_value(token: &str, is_bot: bool) -> String {
    if is_bot { format!("Bot {}", token) } else { token.to_string() }
}

fn user_agent(is_bot: bool) -> &'static str {
    if is_bot {
        "DiscordBot (https://github.com/phamgiahuy082009-prog/discord-lite, 1.0)"
    } else {
        "Discord/250.0 CFNetwork/1496.0.7 Darwin/23.5.0"
    }
}

fn api_login(login: &str, password: &str) -> Result<LoginOutcome, String> {
    let url = "https://discord.com/api/v9/auth/login";
    let payload = json!({
        "login": login,
        "password": password,
        "undelete": false,
        "captcha_key": null,
        "properties": {
            "os": "iOS",
            "browser": "Discord iOS",
            "device": "iPhone",
            "system_locale": "vi-VN",
            "client_version": "250.0",
            "release_channel": "stable"
        }
    });
    let resp = ureq::post(url)
        .set("User-Agent", user_agent(false))
        .set("Content-Type", "application/json")
        .send_string(&payload.to_string());

    match resp {
        Ok(r) => {
            let v: Value = r.into_json().map_err(|e| e.to_string())?;
            if let Some(t) = v["token"].as_str() { return Ok(LoginOutcome::Token(t.to_string())); }
            if v["mfa"].as_bool() == Some(true) {
                return Ok(LoginOutcome::Mfa {
                    ticket: v["ticket"].as_str().unwrap_or("").to_string(),
                    instance_id: v["login_instance_id"].as_str().unwrap_or("").to_string(),
                });
            }
            if v["captcha_key"].is_array() {
                return Err("Discord yêu cầu Captcha. Hãy thử lại sau hoặc dùng Token.".into());
            }
            Err(format!("Phản hồi lạ: {}", v))
        }
        Err(ureq::Error::Status(code, r)) => {
            let v: Value = r.into_json().unwrap_or_default();
            if v["captcha_key"].is_array() {
                return Err("Discord chặn đăng nhập và yêu cầu Captcha. Hãy dùng Token.".into());
            }
            let msg = v["message"].as_str().unwrap_or("Sai email hoặc mật khẩu");
            Err(format!("Lỗi {}: {}", code, msg))
        }
        Err(e) => Err(format!("Lỗi mạng: {}", e)),
    }
}

fn api_mfa_totp(ticket: &str, instance_id: &str, code: &str) -> Result<String, String> {
    let url = "https://discord.com/api/v9/auth/mfa/totp";
    let payload = json!({
        "code": code,
        "ticket": ticket,
        "login_instance_id": instance_id,
        "captcha_key": null,
        "gift_code_sku_id": null
    });
    let resp = ureq::post(url)
        .set("User-Agent", user_agent(false))
        .set("Content-Type", "application/json")
        .send_string(&payload.to_string());
    match resp {
        Ok(r) => {
            let v: Value = r.into_json().map_err(|e| e.to_string())?;
            if let Some(t) = v["token"].as_str() { Ok(t.to_string()) } else { Err(format!("Không lấy được token: {}", v)) }
        }
        Err(ureq::Error::Status(code, r)) => {
            let v: Value = r.into_json().unwrap_or_default();
            Err(format!("MFA lỗi {}: {}", code, v["message"].as_str().unwrap_or("Mã sai")))
        }
        Err(e) => Err(format!("Lỗi mạng: {}", e)),
    }
}

fn api_get(path: &str, token: &str, is_bot: bool) -> Result<Value, String> {
    let url = format!("https://discord.com/api/v10{}", path);
    let auth = auth_value(token, is_bot);
    let ua = user_agent(is_bot);
    for attempt in 0..5 {
        let resp = ureq::get(&url)
            .set("Authorization", &auth)
            .set("User-Agent", ua)
            .call();
        match resp {
            Ok(r) => return r.into_json::<Value>().map_err(|e| e.to_string()),
            Err(ureq::Error::Status(429, r)) => {
                let wait = r.into_json::<Value>().ok()
                    .and_then(|v| v["retry_after"].as_f64())
                    .unwrap_or(1.5);
                std::thread::sleep(Duration::from_secs_f64(wait.min(15.0) + 0.5));
            }
            Err(ureq::Error::Status(401, _)) => return Err("Token sai hoặc hết hạn (401)".into()),
            Err(ureq::Error::Status(code, _)) => {
                if attempt == 4 { return Err(format!("HTTP {}", code)); }
                std::thread::sleep(Duration::from_millis(800));
            }
            Err(e) => {
                if attempt == 4 { return Err(e.to_string()); }
                std::thread::sleep(Duration::from_millis(800));
            }
        }
    }
    Err("Quá nhiều yêu cầu (429)".into())
}

fn api_post(path: &str, token: &str, is_bot: bool, body: Value) -> Result<Value, String> {
    let url = format!("https://discord.com/api/v10{}", path);
    let auth = auth_value(token, is_bot);
    let ua = user_agent(is_bot);
    for _ in 0..5 {
        let resp = ureq::post(&url)
            .set("Authorization", &auth)
            .set("User-Agent", ua)
            .set("Content-Type", "application/json")
            .send_string(&body.to_string());
        match resp {
            Ok(r) => return r.into_json::<Value>().map_err(|e| e.to_string()),
            Err(ureq::Error::Status(429, r)) => {
                let wait = r.into_json::<Value>().ok()
                    .and_then(|v| v["retry_after"].as_f64())
                    .unwrap_or(1.5);
                std::thread::sleep(Duration::from_secs_f64(wait.min(15.0) + 0.5));
            }
            Err(ureq::Error::Status(code, _)) => return Err(format!("HTTP {}", code)),
            Err(e) => return Err(e.to_string()),
        }
    }
    Err("Rate limit (429)".into())
}

fn gateway_thread(token: String, is_bot: bool, tx: Sender<NetMsg>, gen: u64) {
    use futures_util::{SinkExt, StreamExt};
    use tokio::sync::mpsc as tmpsc;
    let rt = match tokio::runtime::Builder::new_current_thread().enable_all().build() {
        Ok(r) => r,
        Err(_) => return,
    };
    rt.block_on(async move {
        loop {
            if CURRENT_GEN.load(Ordering::SeqCst) != gen { return; }
            let ws = tokio_tungstenite::connect_async("wss://gateway.discord.gg/?v=10&encoding=json").await;
            let (ws, _) = match ws { Ok(w) => w, Err(_) => { tokio::time::sleep(Duration::from_secs(3)).await; continue; } };
            let (mut write, mut read) = ws.split();
            let (out_tx, mut out_rx) = tmpsc::unbounded_channel::<String>();
            tokio::spawn(async move {
                while let Some(s) = out_rx.recv().await {
                    if write.send(tokio_tungstenite::tungstenite::Message::Text(s)).await.is_err() { break; }
                }
            });

            let seq = Arc::new(Mutex::new(None::<i64>));
            let mut hb_spawned = false;

            while let Some(msg) = read.next().await {
                if CURRENT_GEN.load(Ordering::SeqCst) != gen { return; }
                let msg = match msg { Ok(m) => m, Err(_) => break };
                let tokio_tungstenite::tungstenite::Message::Text(txt) = msg else { continue };
                let v: Value = serde_json::from_str(&txt).unwrap_or_default();
                if let Some(s) = v["s"].as_i64() { *seq.lock().unwrap() = Some(s); }

                match v["op"].as_i64().unwrap_or(-1) {
                    10 => {
                        let hb_ms = v["d"]["heartbeat_interval"].as_u64().unwrap_or(41250);
                        if !hb_spawned {
                            hb_spawned = true;
                            let out_hb = out_tx.clone();
                            let seq_hb = seq.clone();
                            tokio::spawn(async move {
                                let mut interval = tokio::time::interval(Duration::from_millis(hb_ms));
                                interval.tick().await;
                                loop {
                                    interval.tick().await;
                                    let s = *seq_hb.lock().unwrap();
                                    if out_hb.send(json!({"op":1,"d":s}).to_string()).is_err() { break; }
                                }
                            });
                        }
                        let identify = if is_bot {
                            json!({
                                "op": 2,
                                "d": {
                                    "token": token,
                                    "properties": {"os": "iOS", "browser": "DiscordLiteRust", "device": "iPhone"},
                                    "intents": (1 << 0) | (1 << 9) | (1 << 12) | (1 << 15)
                                }
                            })
                        } else {
                            json!({
                                "op": 2,
                                "d": {
                                    "token": token,
                                    "capabilities": 30717,
                                    "properties": {
                                        "os": "iOS",
                                        "browser": "Discord iOS",
                                        "device": "iPhone",
                                        "system_locale": "vi-VN",
                                        "client_version": "250.0",
                                        "release_channel": "stable"
                                    },
                                    "compress": false,
                                    "client_state": {
                                        "guild_versions": {},
                                        "highest_last_message_id": "0",
                                        "read_state_version": 0,
                                        "user_guild_settings_version": -1,
                                        "user_settings_version": -1
                                    }
                                }
                            })
                        };
                        let _ = out_tx.send(identify.to_string());
                    }
                    1 => {
                        let s = *seq.lock().unwrap();
                        let _ = out_tx.send(json!({"op":1,"d":s}).to_string());
                    }
                    0 => {
                        match v["t"].as_str().unwrap_or("") {
                            "READY" => {
                                let u = v["d"]["user"]["username"].as_str().unwrap_or("?").to_string();
                                let _ = tx.send(NetMsg { gen, ev: NetEvent::GatewayReady(u) });
                            }
                            "MESSAGE_CREATE" => {
                                if let Ok(m) = serde_json::from_value::<Message>(v["d"].clone()) {
                                    let _ = tx.send(NetMsg { gen, ev: NetEvent::NewMessage(m) });
                                }
                            }
                            "MESSAGE_UPDATE" => {
                                if let Ok(m) = serde_json::from_value::<Message>(v["d"].clone()) {
                                    let _ = tx.send(NetMsg { gen, ev: NetEvent::UpdateMessage(m) });
                                }
                            }
                            "MESSAGE_DELETE" => {
                                let id = v["d"]["id"].as_str().unwrap_or("").to_string();
                                let cid = v["d"]["channel_id"].as_str().unwrap_or("").to_string();
                                let _ = tx.send(NetMsg { gen, ev: NetEvent::DeleteMessage(id, cid) });
                            }
                            _ => {}
                        }
                    }
                    7 | 9 => break,
                    _ => {}
                }
            }
            tokio::time::sleep(Duration::from_secs(2)).await;
        }
    });
}

static KEYBOARD_RESULT: Mutex<Option<(i32, String)>> = Mutex::new(None);

#[no_mangle]
pub extern "C" fn rust_ios_keyboard_result(req_id: i32, text: *const c_char) {
    let s = if text.is_null() { String::new() } else { unsafe { CStr::from_ptr(text) }.to_string_lossy().to_string() };
    if let Ok(mut g) = KEYBOARD_RESULT.lock() { *g = Some((req_id, s)); }
}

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

#[cfg(target_os = "ios")]
fn create_surface(instance: &wgpu::Instance, layer_ptr: *mut c_void) -> wgpu::Surface<'static> {
    let raw_window_handle = wgpu::raw_window_handle::RawWindowHandle::UiKit(
        wgpu::raw_window_handle::UiKitWindowHandle::new(
            std::ptr::NonNull::new(layer_ptr).unwrap(),
        ),
    );
    let raw_display_handle = wgpu::raw_window_handle::RawDisplayHandle::UiKit(
        wgpu::raw_window_handle::UiKitDisplayHandle::new(),
    );
    unsafe {
        instance.create_surface_unsafe(wgpu::SurfaceTargetUnsafe::RawHandle {
            raw_window_handle,
            raw_display_handle,
        })
    }.expect("surface")
}

#[cfg(not(target_os = "ios"))]
fn create_surface(_instance: &wgpu::Instance, _layer_ptr: *mut c_void) -> wgpu::Surface<'static> {
    panic!("iOS only")
}

#[no_mangle]
pub extern "C" fn rust_ios_start(layer_ptr: *mut c_void, width: f32, height: f32, scale: f32) {
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::METAL,
        ..Default::default()
    });
    let surface = create_surface(&instance, layer_ptr);
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::HighPerformance,
        compatible_surface: Some(&surface),
        force_fallback_adapter: false,
    })).expect("adapter");

    let (device, queue) = pollster::block_on(adapter.request_device(&wgpu::DeviceDescriptor {
        label: Some("DiscordRustDevice"),
        required_features: wgpu::Features::empty(),
        required_limits: wgpu::Limits::downlevel_defaults(),
        memory_hints: wgpu::MemoryHints::Performance,
    }, None)).expect("device");

    let caps = surface.get_capabilities(&adapter);
    let format = caps.formats.iter().copied().find(|f| !f.is_srgb()).unwrap_or(caps.formats[0]);
    let config = wgpu::SurfaceConfiguration {
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        format,
        width: ((width * scale) as u32).max(1),
        height: ((height * scale) as u32).max(1),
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
    let eng = WgpuEngine { surface, device, queue, config, renderer, ctx, app: UiApp::new(), width_pts: width, height_pts: height, scale };
    *engine_lock().lock().unwrap() = Some(eng);
}

#[no_mangle]
pub extern "C" fn rust_ios_resize(width: f32, height: f32, scale: f32) {
    if let Ok(mut guard) = engine_lock().lock() {
        if let Some(eng) = guard.as_mut() {
            eng.width_pts = width; eng.height_pts = height; eng.scale = scale;
            eng.config.width = ((width * scale) as u32).max(1);
            eng.config.height = ((height * scale) as u32).max(1);
            eng.surface.configure(&eng.device, &eng.config);
            eng.ctx.set_pixels_per_point(scale);
        }
    }
}

static TOUCH_EVENTS: OnceLock<Mutex<Vec<(i32, f32, f32)>>> = OnceLock::new();
fn touch_queue() -> &'static Mutex<Vec<(i32, f32, f32)>> { TOUCH_EVENTS.get_or_init(|| Mutex::new(Vec::new())) }

#[no_mangle]
pub extern "C" fn rust_ios_touch(phase: i32, x: f32, y: f32) {
    if let Ok(mut q) = touch_queue().lock() { q.push((phase, x, y)); }
}

#[no_mangle]
pub extern "C" fn rust_ios_frame() {
    let kb_res = KEYBOARD_RESULT.lock().ok().and_then(|mut g| g.take());
    let touches: Vec<(i32, f32, f32)> = touch_queue().lock().ok().map(|mut q| std::mem::take(&mut *q)).unwrap_or_default();
    let mut guard = match engine_lock().lock() { Ok(g) => g, Err(_) => return };
    let eng = match guard.as_mut() { Some(e) => e, None => return };

    if let Some((req_id, text)) = kb_res {
        match req_id {
            101 | 102 | 103 => {
                eng.app.token = text;
                if req_id == 102 {
                    if !eng.app.token.is_empty() && eng.app.screen == Screen::Login && eng.app.use_token_fallback {
                        eng.app.start_session();
                    }
                }
            }
            200 => {
                if !text.trim().is_empty() {
                    if let Some(cid) = eng.app.selected_channel.clone() {
                        eng.app.send_message(&cid, text.trim());
                    }
                }
            }
            301 => eng.app.login_input = text,
            302 => eng.app.password_input = text,
            303 => eng.app.mfa_code = text,
            _ => {}
        }
    }

    eng.app.poll_events(&eng.ctx);

    let mut raw = egui::RawInput::default();
    raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(eng.width_pts, eng.height_pts)));
    for (phase, x, y) in touches {
        raw.events.push(egui::Event::PointerMoved(Pos2::new(x, y)));
        if phase == 0 {
            raw.events.push(egui::Event::PointerButton { pos: Pos2::new(x, y), button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        } else if phase == 2 {
            raw.events.push(egui::Event::PointerButton { pos: Pos2::new(x, y), button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
        }
    }

    let screen = eng.app.screen;
    let WgpuEngine { ctx, app, .. } = eng;
    let full_output = ctx.run(raw, |c| {
        match screen {
            Screen::Login => app.render_login(c),
            Screen::Mfa => app.render_mfa(c),
            Screen::Main => app.render_main(c),
        }
    });

    let paint_jobs = ctx.tessellate(full_output.shapes, full_output.pixels_per_point);
    let screen_desc = egui_wgpu::ScreenDescriptor {
        size_in_pixels: [eng.config.width, eng.config.height],
        pixels_per_point: full_output.pixels_per_point,
    };
    for (id, delta) in &full_output.textures_delta.set {
        eng.renderer.update_texture(&eng.device, &eng.queue, *id, delta);
    }
    let frame = match eng.surface.get_current_texture() { Ok(f) => f, Err(_) => return };
    let view = frame.texture.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = eng.device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("egui_enc") });
    eng.renderer.update_buffers(&eng.device, &eng.queue, &mut encoder, &paint_jobs, &screen_desc);
    {
        let rpass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("egui_pass"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &view, resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color { r: 0.12, g: 0.125, b: 0.135, a: 1.0 }),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: None, timestamp_writes: None, occlusion_query_set: None,
        });
        let mut rpass = rpass.forget_lifetime();
        eng.renderer.render(&mut rpass, &paint_jobs, &screen_desc);
    }
    eng.queue.submit(Some(encoder.finish()));
    frame.present();
    for id in &full_output.textures_delta.free {
        eng.renderer.free_texture(id);
    }
    ctx.request_repaint();
}
