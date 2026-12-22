import Foundation

public enum ClientError: LocalizedError, Sendable {
    case tokenMissing, unavailable, incompatible, refused(String)
    public var errorDescription: String? {
        switch self {
        case .tokenMissing: "The sound service isn’t ready yet."
        case .unavailable: "The sound service isn’t running."
        case .incompatible: "The sound service sent a reply this app couldn’t read. Update both together."
        case .refused(let message): message
        }
    }
}

public struct APIClient: Sendable {
    public let baseURL: URL
    private let token: String
    private let session: URLSession
    private let iconCache = IconCache()

    public static var tokenURL: URL {
        URL.homeDirectory.appending(path: "Library/Application Support/any-app-any-speaker/api-token")
    }
    public init(baseURL: URL = URL(string: "http://127.0.0.1:47312/v1")!,
                token: String, session: URLSession = APIClient.makeSession()) {
        // A local client must never forward its bearer token to a remote host.
        precondition(baseURL.scheme == "http" && baseURL.host == "127.0.0.1")
        self.baseURL = baseURL
        self.token = token.trimmingCharacters(in: .whitespacesAndNewlines)
        self.session = session
    }
    public static func makeSession() -> URLSession {
        let configuration = URLSessionConfiguration.ephemeral
        configuration.requestCachePolicy = .reloadIgnoringLocalCacheData
        configuration.urlCache = nil
        configuration.httpCookieStorage = nil
        return URLSession(configuration: configuration)
    }
    public static func local() throws -> APIClient {
        guard let data = try? Data(contentsOf: tokenURL),
              let token = String(data: data, encoding: .utf8),
              !token.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            throw ClientError.tokenMissing
        }
        return APIClient(token: token)
    }
    private func request(_ path: String, body: Data? = nil) -> URLRequest {
        var request = URLRequest(url: baseURL.appending(path: path))
        request.setValue("Bearer \(token)", forHTTPHeaderField: "Authorization")
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        request.timeoutInterval = 8
        if let body {
            request.httpMethod = "POST"
            request.httpBody = body
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        return request
    }
    private func check(_ response: URLResponse, data: Data) throws {
        guard let http = response as? HTTPURLResponse else { throw ClientError.incompatible }
        guard (200..<300).contains(http.statusCode) else {
            struct Envelope: Decodable { struct Failure: Decodable { let message: String }; let error: Failure }
            if let envelope = try? JSONDecoder().decode(Envelope.self, from: data) {
                throw ClientError.refused(envelope.error.message)
            }
            if http.statusCode == 401 {
                throw ClientError.refused("The sound service didn’t recognise this app. Reconnect after restarting the service.")
            }
            throw ClientError.refused("The sound service couldn’t make that change. Try again.")
        }
    }
    private func load<T: Decodable>(_ request: URLRequest) async throws -> T {
        do {
            let (data, response) = try await session.data(for: request)
            try check(response, data: data)
            do { return try Wire.decode(T.self, from: data) }
            catch { throw ClientError.incompatible }
        } catch let error as ClientError { throw error }
        catch is CancellationError { throw CancellationError() }
        catch { throw ClientError.unavailable }
    }
    public func state() async throws -> State { try await load(request("state")) }
    public func levels() async throws -> Levels { try await load(request("levels")) }
    public func update(path: String, fields: [String: JSONValue]) async throws -> State {
        guard ["app", "input", "route", "unroute", "settings", "rules", "bring-here", "places"].contains(path) else {
            throw ClientError.incompatible
        }
        let body = try JSONEncoder().encode(fields)
        return try await load(request(path, body: body))
    }
    public func changeNearby(_ action: Nearby.Action, from displayed: Nearby) async throws -> State {
        guard let body = displayed.request(action) else { throw ClientError.incompatible }
        return try await load(request("nearby", body: JSONEncoder().encode(body)))
    }
    public func places(machineId: String, appId: String, home: Bool,
                       destinations: [PlaceDestination], profile: String? = nil) async throws -> State {
        try await update(path: "places", fields: [
            "machine_id": .string(machineId), "app_id": .string(appId), "home": .bool(home),
            "destinations": .array(destinations.map { .object([
                "machine_id": .string($0.machineId), "output_id": $0.outputId.map(JSONValue.string) ?? .null]) }),
            "profile": profile.map(JSONValue.string) ?? .null])
    }
    public func history(routeId: String? = nil, machineId: String? = nil,
                        sinceTMs: UInt64? = nil) async throws -> History {
        guard (routeId != nil) != (machineId != nil) else { throw ClientError.incompatible }
        var req = request("history")
        var components = URLComponents(url: req.url!, resolvingAgainstBaseURL: false)!
        var query = [URLQueryItem(name: routeId == nil ? "machine_id" : "route_id", value: routeId ?? machineId)]
        if let sinceTMs { query.append(URLQueryItem(name: "since_t_ms", value: String(sinceTMs))) }
        components.queryItems = query
        req.url = components.url
        return try await load(req)
    }
    public func icon(_ id: String) async throws -> Data {
        guard id.count == 16, id.allSatisfy({ "0123456789abcdef".contains($0) }) else {
            throw ClientError.incompatible
        }
        if let data = await iconCache.value(id) { return data }
        do {
            var req = request("icons/" + id)
            req.setValue("image/png", forHTTPHeaderField: "Accept")
            let (data, response) = try await session.data(for: req)
            try check(response, data: data)
            guard let http = response as? HTTPURLResponse,
                  http.mimeType == "image/png", data.count <= 48 * 1024,
                  data.starts(with: [137, 80, 78, 71, 13, 10, 26, 10]) else { throw ClientError.incompatible }
            await iconCache.insert(data, for: id)
            return data
        } catch let error as ClientError { throw error }
        catch is CancellationError { throw CancellationError() }
        catch { throw ClientError.unavailable }
    }
    /// Actions may acknowledge without returning a full State (including an empty reply).
    public func perform(_ action: String) async throws {
        guard ["permission", "shutdown"].contains(action) else { throw ClientError.incompatible }
        do {
            var req = request(action, body: Data("{}".utf8))
            if action == "permission" { req.timeoutInterval = 120 }
            let (data, response) = try await session.data(for: req)
            if let http = response as? HTTPURLResponse, [404, 405].contains(http.statusCode) {
                throw ClientError.refused(action == "permission"
                    ? "This sound service can’t ask for permission yet. Update the service, then click Allow again."
                    : "This sound service can’t stop from the app yet. Update the service, then try Quit again. Closing the window leaves sound running.")
            }
            try check(response, data: data)
        } catch let error as ClientError { throw error }
        catch is CancellationError { throw CancellationError() }
        catch { throw ClientError.unavailable }
    }
    /// Full snapshots only. The caller reconnects on EOF or failure.
    public func events(receive: @Sendable (State) async -> Void) async throws {
        var req = request("events")
        req.setValue("text/event-stream", forHTTPHeaderField: "Accept")
        req.timeoutInterval = 3600
        let (bytes, response) = try await session.bytes(for: req)
        guard let http = response as? HTTPURLResponse, http.statusCode == 200,
              http.value(forHTTPHeaderField: "Content-Type")?.hasPrefix("text/event-stream") == true else {
            throw ClientError.incompatible
        }
        var event = "", data = ""
        var lineBytes = Data()
        for try await byte in bytes {
            try Task.checkCancellation()
            if byte != 10 {
                lineBytes.append(byte)
                if lineBytes.count > 1_048_576 { throw ClientError.incompatible }
                continue
            }
            if lineBytes.last == 13 { lineBytes.removeLast() }
            guard let line = String(data: lineBytes, encoding: .utf8) else { throw ClientError.incompatible }
            lineBytes.removeAll(keepingCapacity: true)
            if line.isEmpty {
                if event == "state", !data.isEmpty {
                    guard let state = try? Wire.decode(State.self, from: Data(data.utf8)) else {
                        throw ClientError.incompatible
                    }
                    await receive(state)
                }
                event = ""; data = ""
            } else if line.hasPrefix("event:") {
                event = String(line.dropFirst(6)).trimmingCharacters(in: .whitespaces)
            } else if line.hasPrefix("data:") {
                if !data.isEmpty { data += "\n" }
                data += String(line.dropFirst(5)).trimmingCharacters(in: .whitespaces)
                if data.utf8.count > 1_048_576 { throw ClientError.incompatible }
            }
        }
    }
}

public enum JSONValue: Encodable, Sendable {
    case string(String), number(Double), bool(Bool), null, array([JSONValue]), object([String: JSONValue])
    public func encode(to encoder: any Encoder) throws {
        var container = encoder.singleValueContainer()
        switch self {
        case .string(let value): try container.encode(value)
        case .number(let value): try container.encode(value)
        case .bool(let value): try container.encode(value)
        case .null: try container.encodeNil()
        case .array(let value): try container.encode(value)
        case .object(let value): try container.encode(value)
        }
    }
}

// Content-addressed PNGs need no disk cache. Evict the least recently used entry.
private actor IconCache {
    private var values: [String: Data] = [:]
    private var order: [String] = []
    private var bytes = 0
    func value(_ id: String) -> Data? {
        guard let data = values[id] else { return nil }
        order.removeAll { $0 == id }; order.append(id)
        return data
    }
    func insert(_ data: Data, for id: String) {
        if let old = values[id] { bytes -= old.count }
        order.removeAll { $0 == id }
        values[id] = data; order.append(id); bytes += data.count
        while bytes > 4 * 1024 * 1024 || order.count > 96 {
            let oldest = order.removeFirst()
            bytes -= values.removeValue(forKey: oldest)?.count ?? 0
        }
    }
}
