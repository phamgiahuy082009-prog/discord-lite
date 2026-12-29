import SwiftUI

struct ContentView: View {
    @AppStorage("dl_token") var token = ""
    var body: some View {
        if token.isEmpty { LoginView() } else { GuildListView() }
    }
}

struct LoginView: View {
    @AppStorage("dl_token") var token = ""
    @State private var input = ""
    @State private var error = ""
    @State private var loading = false

    var body: some View {
        VStack(spacing: 16) {
            Text("Discord Lite").font(.largeTitle.bold()).foregroundColor(.indigo)
            Text("Nhập Bot Token").font(.subheadline).foregroundColor(.secondary)
            SecureField("Bot Token", text: $input)
                .textFieldStyle(.roundedBorder)
                .autocorrectionDisabled()
                .textInputAutocapitalization(.never)
            Button {
                login()
            } label: {
                if loading { ProgressView() } else { Text("Đăng nhập") }
            }
            .buttonStyle(.borderedProminent)
            .disabled(input.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || loading)
            if !error.isEmpty {
                Text(error).foregroundColor(.red).font(.caption).multilineTextAlignment(.center)
            }
        }
        .padding(24)
    }

    func login() {
        let t = input.trimmingCharacters(in: .whitespacesAndNewlines)
        loading = true
        error = ""
        DispatchQueue.global().async {
            do {
                _ = try DiscordAPI.fetchGuilds(token: t)
                DispatchQueue.main.async {
                    loading = false
                    token = t
                }
            } catch {
                DispatchQueue.main.async {
                    loading = false
                    self.error = "Lỗi: \(error.localizedDescription)"
                }
            }
        }
    }
}

struct GuildListView: View {
    @AppStorage("dl_token") var token = ""
    @State private var guilds: [Guild] = []
    @State private var error = ""

    var body: some View {
        NavigationStack {
            Group {
                if !error.isEmpty {
                    Text(error).foregroundColor(.red).padding()
                } else if guilds.isEmpty {
                    ProgressView()
                } else {
                    List(guilds) { g in
                        NavigationLink {
                            ChannelListView(guild: g)
                        } label: {
                            HStack(spacing: 12) {
                                AsyncImage(url: URL(string: g.iconUrl ?? "")) { img in
                                    img.resizable().scaledToFill()
                                } placeholder: {
                                    Circle().fill(Color.indigo.opacity(0.25))
                                }
                                .frame(width: 38, height: 38)
                                .clipShape(Circle())
                                Text(g.name)
                            }
                        }
                    }
                    .refreshable { await load() }
                }
            }
            .navigationTitle("Servers")
            .toolbar {
                Button("Đăng xuất") { token = "" }
            }
            .task { await load() }
        }
    }

    func load() async {
        let t = token
        do {
            let res = try await Task.detached(priority: .userInitiated) {
                try DiscordAPI.fetchGuilds(token: t)
            }.value
            guilds = res
            error = ""
        } catch {
            self.error = "Lỗi tải servers: \(error.localizedDescription)"
        }
    }
}

struct ChannelListView: View {
    @AppStorage("dl_token") var token = ""
    let guild: Guild
    @State private var channels: [Channel] = []
    @State private var error = ""

    var body: some View {
        Group {
            if !error.isEmpty {
                Text(error).foregroundColor(.red).padding()
            } else if channels.isEmpty {
                ProgressView()
            } else {
                List(channels) { c in
                    NavigationLink {
                        MessageListView(channel: c)
                    } label: {
                        Text("# \(c.name)")
                    }
                }
            }
        }
        .navigationTitle(guild.name)
        .navigationBarTitleDisplayMode(.inline)
        .task { await load() }
    }

    func load() async {
        let t = token
        let gid = guild.id
        do {
            let res = try await Task.detached(priority: .userInitiated) {
                try DiscordAPI.fetchChannels(token: t, guildId: gid)
            }.value
            channels = res
            error = ""
        } catch {
            self.error = "Lỗi tải channels: \(error.localizedDescription)"
        }
    }
}

struct MessageListView: View {
    @AppStorage("dl_token") var token = ""
    let channel: Channel
    @State private var messages: [Message] = []
    @State private var draft = ""
    @State private var error = ""

    var body: some View {
        VStack(spacing: 0) {
            ScrollViewReader { proxy in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 10) {
                        ForEach(messages) { m in
                            HStack(alignment: .top, spacing: 8) {
                                AsyncImage(url: URL(string: m.avatarUrl ?? "")) { img in
                                    img.resizable().scaledToFill()
                                } placeholder: {
                                    Circle().fill(Color.indigo.opacity(0.25))
                                }
                                .frame(width: 32, height: 32)
                                .clipShape(Circle())
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(m.authorName).font(.caption.bold())
                                    Text(m.content).font(.body)
                                }
                            }
                            .id(m.id)
                        }
                    }
                    .padding(12)
                }
                .onChange(of: messages.count) { _ in
                    if let last = messages.last {
                        withAnimation { proxy.scrollTo(last.id, anchor: .bottom) }
                    }
                }
            }
            Divider()
            HStack(spacing: 8) {
                TextField("Nhắn tin...", text: $draft)
                    .textFieldStyle(.roundedBorder)
                Button("Gửi") { send() }
                    .buttonStyle(.borderedProminent)
                    .disabled(draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
            .padding(8)
        }
        .navigationTitle("# \(channel.name)")
        .navigationBarTitleDisplayMode(.inline)
        .task {
            await load()
            while !Task.isCancelled {
                try? await Task.sleep(nanoseconds: 2_000_000_000)
                await load(silent: true)
            }
        }
    }

    func load(silent: Bool = false) async {
        let t = token
        let cid = channel.id
        do {
            let res = try await Task.detached(priority: .userInitiated) {
                try DiscordAPI.fetchMessages(token: t, channelId: cid, limit: 50)
            }.value
            messages = res
            error = ""
        } catch {
            if !silent { self.error = error.localizedDescription }
        }
    }

    func send() {
        let text = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !text.isEmpty else { return }
        draft = ""
        let t = token
        let cid = channel.id
        Task.detached(priority: .userInitiated) {
            do {
                let msg = try DiscordAPI.sendMessage(token: t, channelId: cid, content: text)
                await MainActor.run {
                    if !messages.contains(where: { $0.id == msg.id }) {
                        messages.append(msg)
                    }
                }
            } catch {
                await MainActor.run {
                    self.error = "Lỗi gửi: \(error.localizedDescription)"
                }
            }
        }
    }
}
