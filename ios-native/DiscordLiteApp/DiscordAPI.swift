import Foundation

struct Guild: Identifiable, Decodable {
    let id: String
    let name: String
    let iconUrl: String?
}
struct Channel: Identifiable, Decodable {
    let id: String
    let name: String
    let kind: Int
    let position: Int
}
struct Message: Identifiable, Decodable {
    let id: String
    let channelId: String
    let authorName: String
    let content: String
    let timestamp: String
    let avatarUrl: String?
}
struct APIError: Decodable { let error: String }

enum DiscordAPI {
    static let decoder: JSONDecoder = {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return d
    }()

    private static func take(_ ptr: UnsafeMutablePointer<CChar>?) -> Data? {
        guard let ptr else { return nil }
        defer { discord_free_string(ptr) }
        return String(cString: ptr).data(using: .utf8)
    }

    static func fetchGuilds(token: String) throws -> [Guild] {
        let ptr = token.withCString { discord_fetch_guilds($0) }
        return try decodeArray([Guild].self, from: take(ptr))
    }

    static func fetchChannels(token: String, guildId: String) throws -> [Channel] {
        let ptr = token.withCString { t in
            guildId.withCString { g in
                discord_fetch_channels(t, g)
            }
        }
        return try decodeArray([Channel].self, from: take(ptr))
    }

    static func fetchMessages(token: String, channelId: String, limit: Int32 = 50) throws -> [Message] {
        let ptr = token.withCString { t in
            channelId.withCString { c in
                discord_fetch_messages(t, c, limit)
            }
        }
        return try decodeArray([Message].self, from: take(ptr))
    }

    static func sendMessage(token: String, channelId: String, content: String) throws -> Message {
        let ptr = token.withCString { t in
            channelId.withCString { c in
                content.withCString { m in
                    discord_send_message(t, c, m)
                }
            }
        }
        guard let data = take(ptr) else { throw NSError(domain: "ffi", code: 1) }
        if let e = try? decoder.decode(APIError.self, from: data) {
            throw NSError(domain: e.error, code: 1)
        }
        return try decoder.decode(Message.self, from: data)
    }

    private static func decodeArray<T: Decodable>(_ type: [T].Type, from data: Data?) throws -> [T] {
        guard let data else { throw NSError(domain: "ffi", code: 1) }
        if let e = try? decoder.decode(APIError.self, from: data) {
            throw NSError(domain: e.error, code: 1)
        }
        return try decoder.decode(type, from: data)
    }
}
