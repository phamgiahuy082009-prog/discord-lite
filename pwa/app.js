import init, { fetch_guilds, fetch_channels, fetch_messages, send_message, start_gateway } from "./pkg/discord_pwa.js";

let token = localStorage.getItem("dl_token") || "";
let currentGuild = null;
let currentChannel = null;
let guilds = [];
let channels = [];
let messages = [];

const $ = (id) => document.getElementById(id);

async function boot() {
  await init();
  if (token) {
    await tryLogin(token);
  }
}

async function tryLogin(t) {
  try {
    guilds = JSON.parse(await fetch_guilds(t));
    token = t;
    localStorage.setItem("dl_token", t);
    $("login-screen").style.display = "none";
    $("app").style.display = "flex";
    renderGuilds();
    start_gateway(t, (raw) => {
      const ev = JSON.parse(raw);
      if (ev.type === "message" && currentChannel && ev.data.channel_id === currentChannel.id) {
        messages.push(ev.data);
        renderMessages();
      }
    });
  } catch (e) {
    $("login-error").textContent = "Lỗi đăng nhập: " + e;
    $("login-screen").style.display = "flex";
    $("app").style.display = "none";
  }
}

function renderGuilds() {
  const el = $("guilds-pane");
  el.innerHTML = guilds.map(g =>
    `<div class="pane-item ${currentGuild?.id === g.id ? 'selected' : ''}" data-id="${g.id}">${g.name}</div>`
  ).join("");
  el.querySelectorAll(".pane-item").forEach(d => {
    d.onclick = () => openGuild(guilds.find(g => g.id === d.dataset.id));
  });
}

async function openGuild(g) {
  currentGuild = g;
  currentChannel = null;
  messages = [];
  channels = JSON.parse(await fetch_channels(token, g.id));
  renderGuilds();
  renderChannels();
  renderMessages();
  $("title").textContent = g.name;
}

function renderChannels() {
  const el = $("channels-pane");
  el.innerHTML = channels.map(c =>
    `<div class="pane-item ${currentChannel?.id === c.id ? 'selected' : ''}" data-id="${c.id}"># ${c.name}</div>`
  ).join("");
  el.querySelectorAll(".pane-item").forEach(d => {
    d.onclick = () => openChannel(channels.find(c => c.id === d.dataset.id));
  });
}

async function openChannel(c) {
  currentChannel = c;
  messages = JSON.parse(await fetch_messages(token, c.id, 50));
  renderChannels();
  renderMessages();
  $("title").textContent = (currentGuild?.name || "") + " / #" + c.name;
}

function renderMessages() {
  const el = $("messages");
  el.innerHTML = messages.map(m => {
    const time = m.timestamp ? new Date(m.timestamp).toLocaleTimeString([], {hour:'2-digit', minute:'2-digit'}) : "";
    const av = m.avatar_url || "https://cdn.discordapp.com/embed/avatars/0.png";
    return `<div class="msg">
      <img src="${av}" />
      <div class="body">
        <div><span class="author">${m.author_name}</span><span class="time">${time}</span></div>
        <div class="text">${m.content}</div>
      </div>
    </div>`;
  }).join("");
  el.scrollTop = el.scrollHeight;
}

$("login-btn").onclick = () => tryLogin($("token-input").value.trim());
$("token-input").addEventListener("keydown", e => { if (e.key === "Enter") $("login-btn").click(); });

$("send-btn").onclick = async () => {
  const text = $("msg-input").value.trim();
  if (!text || !currentChannel) return;
  $("msg-input").value = "";
  try {
    const msg = JSON.parse(await send_message(token, currentChannel.id, text));
    if (!messages.some(x => x.id === msg.id)) {
      messages.push(msg);
      renderMessages();
    }
  } catch (e) {
    alert("Lỗi gửi: " + e);
  }
};
$("msg-input").addEventListener("keydown", e => { if (e.key === "Enter") $("send-btn").click(); });

$("btn-guilds").onclick = () => $("guilds-pane").classList.toggle("hidden");
$("btn-refresh").onclick = () => { if (currentChannel) openChannel(currentChannel); };

if ("serviceWorker" in navigator) {
  navigator.serviceWorker.register("./sw.js").catch(() => {});
}

boot();
